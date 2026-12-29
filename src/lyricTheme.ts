export type LyricColorId = 'amber' | 'moon' | 'sky' | 'sakura' | 'mint' | 'violet'
export type SurfaceTone = 'dark' | 'light'

export interface LyricTonePalette {
  c1: string
  c2: string
  unsung: string
  subColor: string
  transColor: string
  mainFilter: string
  subShadow: string
}

export interface LyricColorPreset {
  id: LyricColorId
  label: string
  swatch: [string, string]
  stageTranslation: string
  dark: LyricTonePalette
  light: LyricTonePalette
}

const DARK_MAIN_FILTER =
  'drop-shadow(0 1px 2px rgba(0, 0, 0, 0.92)) drop-shadow(0 4px 16px rgba(0, 0, 0, 0.72))'
const DARK_SUB_SHADOW = '0 1px 3px rgba(0, 0, 0, 0.90), 0 3px 12px rgba(0, 0, 0, 0.65)'
const LIGHT_MAIN_FILTER =
  'drop-shadow(0 0 6px rgba(255, 255, 255, 0.98)) drop-shadow(0 0 14px rgba(255, 255, 255, 0.92)) drop-shadow(0 1px 2px rgba(255, 255, 255, 0.96))'
const LIGHT_SUB_SHADOW = '0 0 6px rgba(255, 255, 255, 0.98), 0 0 12px rgba(255, 255, 255, 0.92)'

export const LYRIC_COLOR_PRESETS: readonly LyricColorPreset[] = [
  {
    id: 'amber',
    label: '琥珀金',
    swatch: ['#F59E0B', '#FDE68A'],
    stageTranslation: 'rgba(255, 251, 235, 0.90)',
    dark: {
      c1: '#F59E0B',
      c2: '#FDE68A',
      unsung: 'rgba(255, 255, 255, 0.88)',
      subColor: 'rgba(255, 255, 255, 0.76)',
      transColor: 'rgba(254, 243, 199, 0.86)',
      mainFilter: DARK_MAIN_FILTER,
      subShadow: DARK_SUB_SHADOW,
    },
    light: {
      c1: '#B45309',
      c2: '#D97706',
      unsung: 'rgba(24, 30, 44, 0.90)',
      subColor: 'rgba(30, 41, 59, 0.78)',
      transColor: 'rgba(146, 64, 14, 0.88)',
      mainFilter: LIGHT_MAIN_FILTER,
      subShadow: LIGHT_SUB_SHADOW,
    },
  },
  {
    id: 'moon',
    label: '月光白',
    swatch: ['#CBD5E1', '#FFFFFF'],
    stageTranslation: 'rgba(241, 245, 249, 0.86)',
    dark: {
      c1: '#E2E8F0',
      c2: '#FFFFFF',
      unsung: 'rgba(255, 255, 255, 0.44)',
      subColor: 'rgba(226, 232, 240, 0.72)',
      transColor: 'rgba(241, 245, 249, 0.84)',
      mainFilter: DARK_MAIN_FILTER,
      subShadow: DARK_SUB_SHADOW,
    },
    light: {
      c1: '#0F172A',
      c2: '#334155',
      unsung: 'rgba(100, 116, 139, 0.62)',
      subColor: 'rgba(51, 65, 85, 0.78)',
      transColor: 'rgba(30, 41, 59, 0.86)',
      mainFilter: LIGHT_MAIN_FILTER,
      subShadow: LIGHT_SUB_SHADOW,
    },
  },
  {
    id: 'sky',
    label: '晴空蓝',
    swatch: ['#38BDF8', '#BAE6FD'],
    stageTranslation: 'rgba(224, 242, 254, 0.90)',
    dark: {
      c1: '#38BDF8',
      c2: '#BAE6FD',
      unsung: 'rgba(255, 255, 255, 0.88)',
      subColor: 'rgba(255, 255, 255, 0.76)',
      transColor: 'rgba(224, 242, 254, 0.88)',
      mainFilter: DARK_MAIN_FILTER,
      subShadow: DARK_SUB_SHADOW,
    },
    light: {
      c1: '#0369A1',
      c2: '#0284C7',
      unsung: 'rgba(24, 30, 44, 0.90)',
      subColor: 'rgba(30, 41, 59, 0.78)',
      transColor: 'rgba(7, 89, 133, 0.88)',
      mainFilter: LIGHT_MAIN_FILTER,
      subShadow: LIGHT_SUB_SHADOW,
    },
  },
  {
    id: 'sakura',
    label: '绯樱粉',
    swatch: ['#FB7185', '#FECDD3'],
    stageTranslation: 'rgba(255, 228, 230, 0.90)',
    dark: {
      c1: '#FB7185',
      c2: '#FECDD3',
      unsung: 'rgba(255, 255, 255, 0.88)',
      subColor: 'rgba(255, 255, 255, 0.76)',
      transColor: 'rgba(255, 228, 230, 0.88)',
      mainFilter: DARK_MAIN_FILTER,
      subShadow: DARK_SUB_SHADOW,
    },
    light: {
      c1: '#BE123C',
      c2: '#E11D48',
      unsung: 'rgba(24, 30, 44, 0.90)',
      subColor: 'rgba(30, 41, 59, 0.78)',
      transColor: 'rgba(159, 18, 57, 0.88)',
      mainFilter: LIGHT_MAIN_FILTER,
      subShadow: LIGHT_SUB_SHADOW,
    },
  },
  {
    id: 'mint',
    label: '薄荷绿',
    swatch: ['#34D399', '#A7F3D0'],
    stageTranslation: 'rgba(209, 250, 229, 0.90)',
    dark: {
      c1: '#34D399',
      c2: '#A7F3D0',
      unsung: 'rgba(255, 255, 255, 0.88)',
      subColor: 'rgba(255, 255, 255, 0.76)',
      transColor: 'rgba(209, 250, 229, 0.88)',
      mainFilter: DARK_MAIN_FILTER,
      subShadow: DARK_SUB_SHADOW,
    },
    light: {
      c1: '#047857',
      c2: '#059669',
      unsung: 'rgba(24, 30, 44, 0.90)',
      subColor: 'rgba(30, 41, 59, 0.78)',
      transColor: 'rgba(6, 95, 70, 0.88)',
      mainFilter: LIGHT_MAIN_FILTER,
      subShadow: LIGHT_SUB_SHADOW,
    },
  },
  {
    id: 'violet',
    label: '暮光紫',
    swatch: ['#A78BFA', '#DDD6FE'],
    stageTranslation: 'rgba(237, 233, 254, 0.90)',
    dark: {
      c1: '#A78BFA',
      c2: '#DDD6FE',
      unsung: 'rgba(255, 255, 255, 0.88)',
      subColor: 'rgba(255, 255, 255, 0.76)',
      transColor: 'rgba(237, 233, 254, 0.88)',
      mainFilter: DARK_MAIN_FILTER,
      subShadow: DARK_SUB_SHADOW,
    },
    light: {
      c1: '#6D28D9',
      c2: '#7C3AED',
      unsung: 'rgba(24, 30, 44, 0.90)',
      subColor: 'rgba(30, 41, 59, 0.78)',
      transColor: 'rgba(91, 33, 182, 0.88)',
      mainFilter: LIGHT_MAIN_FILTER,
      subShadow: LIGHT_SUB_SHADOW,
    },
  },
]

export function getLyricColorPreset(id: string | undefined): LyricColorPreset {
  return LYRIC_COLOR_PRESETS.find((preset) => preset.id === id) ?? LYRIC_COLOR_PRESETS[0]
}
