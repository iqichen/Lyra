import React from 'react'
import ReactDOM from 'react-dom/client'
import { isTauri } from '@tauri-apps/api/core'
import { getCurrentWindow } from '@tauri-apps/api/window'
import './index.css'
import { FloatingOverlay } from './components/FloatingOverlay'
import { KtvStage } from './components/KtvStage'

function Root() {
  const isStage = isTauri() ? getCurrentWindow().label === 'stage' : !window.location.hash.includes('overlay')
  return isStage ? <KtvStage /> : <FloatingOverlay />
}

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <Root />
  </React.StrictMode>
)
