export function playbackTime(ticks) {
  const seconds = Math.floor(ticks / 1e7)
  return Math.floor(seconds / 60) + ':' + String(seconds % 60).padStart(2, '0')
}
