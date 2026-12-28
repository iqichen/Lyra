import React from 'react'
import ReactDOM from 'react-dom/client'
import { getCurrentWindow } from '@tauri-apps/api/window'
import './index.css'
import { FloatingOverlay } from './components/FloatingOverlay'
import { KtvStage } from './components/KtvStage'

function Root() {
  let isStage = false
  try {
    isStage = getCurrentWindow().label === 'stage'
  } catch {
    isStage = window.location.hash.includes('stage')
  }
  return isStage ? <KtvStage /> : <FloatingOverlay />
}

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <Root />
  </React.StrictMode>
)
