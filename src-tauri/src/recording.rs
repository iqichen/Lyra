//! One WAV per take. Only the disk worker opens files. Render never waits on it.
use ringbuf::{
    traits::{Consumer, Observer, Producer, Split},
    HeapCons, HeapProd, HeapRb,
};
use std::{
    fs::{self, File},
    io::{self, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
        mpsc, Arc,
    },
    thread,
    time::Duration,
};

type Frame = [i16; 2];
type Reply = mpsc::Sender<Result<String, String>>;
enum Command {
    Start(PathBuf, u32, Option<String>, Reply),
    Finish(Reply),
    Shutdown,
}

#[derive(Default)]
struct Flags {
    active: AtomicBool,
    writing: AtomicBool,
    failed: AtomicBool,
    frames: AtomicU64,
}

#[derive(Clone)]
pub struct Control {
    flags: Arc<Flags>,
    tx: mpsc::Sender<Command>,
}

pub struct Tap {
    producer: HeapProd<Frame>,
    flags: Arc<Flags>,
}

pub struct Worker {
    pub control: Control,
    handle: Option<thread::JoinHandle<()>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.control.tx.send(Command::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

pub fn folder() -> io::Result<PathBuf> {
    let dir = std::env::current_exe()?.with_file_name("录音");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

impl Control {
    pub fn status(&self) -> (bool, u64, bool) {
        (
            self.flags.active.load(SeqCst),
            self.flags.frames.load(SeqCst),
            self.flags.failed.load(SeqCst),
        )
    }

    pub fn set(&self, rate: Option<u32>, label: Option<String>) -> Result<String, String> {
        let (tx, rx) = mpsc::channel();
        let cmd = match rate {
            Some(rate) => Command::Start(
                folder().map_err(|e| format!("无法创建录音文件夹，{e}"))?,
                rate,
                label,
                tx,
            ),
            None => Command::Finish(tx),
        };
        self.tx.send(cmd).map_err(|_| "音频设备已切换")?;
        rx.recv().map_err(|_| "录音线程已结束")?
    }
}

impl Tap {
    pub fn begin(&self) -> bool {
        if !self.flags.active.load(SeqCst) {
            return false;
        }
        self.flags.writing.store(true, SeqCst);
        if self.flags.active.load(SeqCst) {
            true
        } else {
            self.end();
            false
        }
    }
    #[inline]
    pub fn push(&mut self, left: f32, right: f32) {
        let pcm = |x: f32| (x.clamp(-1., 1.) * 32767.).round() as i16;
        if self.producer.try_push([pcm(left), pcm(right)]).is_err() {
            self.flags.active.store(false, SeqCst);
            self.flags.failed.store(true, SeqCst);
        }
    }
    pub fn end(&self) {
        self.flags.writing.store(false, SeqCst);
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        // Do not leave the disk worker waiting if an audio callback unwinds.
        self.end();
    }
}

fn header(rate: u32, size: u32) -> [u8; 44] {
    let mut h = [0; 44];
    h[..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36 + size).to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes());
    h[22..24].copy_from_slice(&2u16.to_le_bytes());
    h[24..28].copy_from_slice(&rate.to_le_bytes());
    h[28..32].copy_from_slice(&(rate * 4).to_le_bytes());
    h[32..34].copy_from_slice(&4u16.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..].copy_from_slice(&size.to_le_bytes());
    h
}

fn sanitize_label(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
                ' '
            } else {
                c
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim_matches([' ', '.']);
    trimmed.chars().take(64).collect::<String>().trim_end_matches([' ', '.']).to_string()
}

pub fn track_label(title: &str, artist: &str) -> Option<String> {
    let t = sanitize_label(title);
    let a = sanitize_label(artist);
    match (t.is_empty(), a.is_empty()) {
        (false, false) => Some(format!("{t} - {a}")),
        (false, true) => Some(t),
        _ => None,
    }
}

struct Wav {
    file: File,
    name: String,
    rate: u32,
    size: u32,
    checkpoint: u32,
}
impl Wav {
    fn create(dir: &Path, rate: u32, label: Option<&str>) -> io::Result<Self> {
        let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let stamp = format!(
            "{:04}{:02}{:02}-{:02}{:02}{:02}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
        );
        let prefix = label
            .map(sanitize_label)
            .filter(|s| !s.is_empty())
            .map(|s| format!("{s} - {stamp}"))
            .unwrap_or_else(|| format!("Lyra-{stamp}"));
        for i in 0..1000 {
            let name = if i == 0 {
                format!("{prefix}.wav")
            } else {
                format!("{prefix}-{i}.wav")
            };
            let mut file = match File::create_new(dir.join(&name)) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                result => result?,
            };
            file.write_all(&header(rate, 0))?;
            return Ok(Self {
                file,
                name,
                rate,
                size: 0,
                checkpoint: 0,
            });
        }
        Err(io::Error::other("录音文件重名"))
    }

    fn update(&mut self) -> io::Result<()> {
        self.file.rewind()?;
        self.file.write_all(&header(self.rate, self.size))?;
        self.file.seek(SeekFrom::Start(44 + self.size as u64))?;
        self.checkpoint = self.size;
        Ok(())
    }

    fn drain(&mut self, consumer: &mut HeapCons<Frame>, flags: &Flags) -> io::Result<()> {
        let mut bytes = [0u8; 16384];
        let mut left = consumer.occupied_len();
        while left > 0 {
            let n = left.min(bytes.len() / 4);
            let count = (n * 4) as u32;
            if self.size > u32::MAX - 36 - count {
                return Err(io::Error::other("WAV 已达 4 GB 上限"));
            }
            for pair in bytes[..n * 4].as_chunks_mut::<4>().0 {
                let [l, r] = consumer.try_pop().unwrap();
                pair[..2].copy_from_slice(&l.to_le_bytes());
                pair[2..].copy_from_slice(&r.to_le_bytes());
            }
            self.file.write_all(&bytes[..n * 4])?;
            self.size += count;
            left -= n;
            flags.frames.store((self.size / 4) as u64, SeqCst);
            if self.size - self.checkpoint >= self.rate * 4 {
                self.update()?;
            }
        }
        Ok(())
    }
}

fn finish(
    wav: &mut Option<Wav>,
    queue: &mut HeapCons<Frame>,
    flags: &Flags,
) -> Result<String, String> {
    flags.active.store(false, SeqCst);
    while flags.writing.load(SeqCst) {
        thread::sleep(Duration::from_millis(1));
    }
    let Some(mut file) = wav.take() else {
        return Err("录音已停止".into());
    };
    let drain = file.drain(queue, flags);
    let update = file.update().and_then(|_| file.file.flush());
    if let Err(e) = drain.and(update) {
        flags.failed.store(true, SeqCst);
        return Err(format!("录音未完整保存，{e}"));
    }
    if flags.failed.load(SeqCst) {
        return Err("写入过慢，录音提前结束".into());
    }
    Ok(file.name)
}

pub fn channel() -> io::Result<(Worker, Tap)> {
    let (producer, mut queue) = HeapRb::<Frame>::new(262144).split();
    let (tx, rx) = mpsc::channel();
    let flags = Arc::new(Flags::default());
    let control = Control {
        flags: flags.clone(),
        tx,
    };
    let tap = Tap {
        producer,
        flags: flags.clone(),
    };
    let handle = thread::Builder::new()
        .name("lyra-wav".into())
        .spawn(move || {
            let mut wav: Option<Wav> = None;
            loop {
                let cmd = if let Some(w) = wav.as_mut() {
                    if w.drain(&mut queue, &flags).is_err() {
                        flags.failed.store(true, SeqCst);
                    }
                    if flags.failed.load(SeqCst) {
                        let _ = finish(&mut wav, &mut queue, &flags);
                        continue;
                    }
                    match rx.recv_timeout(Duration::from_millis(20)) {
                        Ok(cmd) => cmd,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(_) => Command::Shutdown,
                    }
                } else {
                    rx.recv().unwrap_or(Command::Shutdown)
                };
                match cmd {
                    Command::Start(dir, rate, label, reply) => {
                        let result = if wav.is_some() {
                            Err("正在录音".into())
                        } else {
                            Wav::create(&dir, rate, label.as_deref())
                                .map(|w| {
                                    let name = w.name.clone();
                                    queue.clear();
                                    wav = Some(w);
                                    flags.failed.store(false, SeqCst);
                                    flags.frames.store(0, SeqCst);
                                    flags.active.store(true, SeqCst);
                                    name
                                })
                                .map_err(|e| format!("无法创建录音，{e}"))
                        };
                        let _ = reply.send(result);
                    }
                    Command::Finish(reply) => {
                        let _ = reply.send(finish(&mut wav, &mut queue, &flags));
                    }
                    Command::Shutdown => {
                        let _ = finish(&mut wav, &mut queue, &flags);
                        break;
                    }
                }
            }
        })?;
    Ok((
        Worker {
            control,
            handle: Some(handle),
        },
        tap,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn two_takes_and_session_shutdown_finalize_distinct_stereo_files() {
        let dir = std::env::temp_dir().join(format!("lyra-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (worker, mut tap) = channel().unwrap();
        let control = worker.control.clone();
        let start = |label: Option<&str>| {
            let (tx, rx) = mpsc::channel();
            control
                .tx
                .send(Command::Start(dir.clone(), 48000, label.map(String::from), tx))
                .unwrap();
            rx.recv().unwrap().unwrap()
        };
        assert_eq!(
            track_label("晴天 / Live:版*", "周杰伦?").as_deref(),
            Some("晴天 Live 版 - 周杰伦")
        );
        assert_eq!(track_label("", "周杰伦"), None);
        assert!(!tap.begin());
        let first = start(track_label("晴天", "周杰伦").as_deref());
        assert!(first.starts_with("晴天 - 周杰伦 - ") && first.ends_with(".wav"));
        assert!(tap.begin());
        for _ in 0..48001 {
            tap.push(0.5, -0.5);
        }
        tap.end();
        assert_eq!(control.set(None, None).unwrap(), first);
        assert!(!tap.begin());
        let second = start(None);
        assert!(second.starts_with("Lyra-") && second.ends_with(".wav"));
        assert_ne!(first, second);
        assert!(tap.begin());
        tap.push(0.5, -0.5);
        tap.end();
        drop(worker);
        for (name, frames) in [(first, 48001), (second, 1)] {
            let path = dir.join(name);
            let data = fs::read(&path).unwrap();
            assert_eq!(data.len(), 44 + frames * 4);
            assert_eq!(&data[0..44], &header(48000, frames as u32 * 4));
            assert_eq!(&data[44..48], &[0, 64, 0, 192]);
            fs::remove_file(path).unwrap();
        }
        let _ = fs::remove_dir(dir);
    }
}
