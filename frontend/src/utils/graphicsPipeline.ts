export type GraphicsEngine = 'dlss' | 'xess'
export type FgEngine = GraphicsEngine | 'vfg'
export interface GraphicsSelection {
  srEnabled: boolean
  srEngine: GraphicsEngine
  fgEnabled: boolean
  fgEngine: FgEngine
}
export function fgEngineNeedsRestart(selected: FgEngine | undefined, running: FgEngine | null, switchable = false) {
  return !!selected && !!running && selected !== running && (!switchable || selected === 'vfg' || running === 'vfg')
}
export function graphicsRoute(selection: GraphicsSelection, nr: boolean) {
  const nvidia = nr || (selection.srEnabled && selection.srEngine === 'dlss') || (selection.fgEnabled && selection.fgEngine !== 'xess')
  // NVIDIA sessions prepare the selected FG bridge at launch, even when paused.
  const xess = (selection.srEnabled && selection.srEngine === 'xess') || ((selection.fgEnabled || nvidia) && selection.fgEngine === 'xess')
  const conflict = selection.srEnabled && selection.srEngine === 'xess' && nvidia
  return { nvidia, xess, conflict, any: nr || selection.srEnabled || selection.fgEnabled }
}
export function readGraphicsSelection(value: unknown): GraphicsSelection | null {
  if (!value || typeof value !== 'object') return null
  const item = value as Record<string, unknown>
  if (typeof item.srEnabled !== 'boolean' || typeof item.fgEnabled !== 'boolean'
    || (item.srEngine !== 'dlss' && item.srEngine !== 'xess') || (item.fgEngine !== 'dlss' && item.fgEngine !== 'xess' && item.fgEngine !== 'vfg')) return null
  return { srEnabled: item.srEnabled, srEngine: item.srEngine, fgEnabled: item.fgEnabled, fgEngine: item.fgEngine }
}
