import { expect, test } from 'bun:test'
import { createPinia } from 'pinia'
import { useAppStore } from '../src/stores/app'
import type { FirmwareInfo } from '../src/utils/tauri'

function firmware(version: string): FirmwareInfo {
  return { name: version, version, url: 'https://example.com/firmware.zip', filename: 'firmware.zip', size: '1 B' }
}

test('firmware refreshes share a request and preserve the latest valid user selection', async () => {
  const store = useAppStore(createPinia())
  const first = firmware('21.0.0')
  const second = firmware('20.0.0')
  store.availableFirmwareInfos = [first, second]
  store.targetFirmwareVersion = first.version
  let resolve!: (value: FirmwareInfo[]) => void
  let calls = 0
  const previousWindow = globalThis.window
  Object.defineProperty(globalThis, 'window', {
    configurable: true,
    value: {
      __TAURI_INTERNALS__: {
        invoke(command: string) {
          expect(command).toBe('get_available_firmware_infos')
          calls++
          return new Promise<FirmwareInfo[]>(res => { resolve = res })
        },
      },
    },
  })
  try {
    const fromYuzu = store.updateAvailableFirmwareInfos()
    const fromRyujinx = store.updateAvailableFirmwareInfos()
    expect(calls).toBe(1)
    expect(store.targetFirmwareVersion).toBe(first.version)
    store.targetFirmwareVersion = second.version
    resolve([first, second])
    await Promise.all([fromYuzu, fromRyujinx])
    expect(store.targetFirmwareVersion).toBe(second.version)

    const next = store.updateAvailableFirmwareInfos()
    expect(calls).toBe(2)
    resolve([first])
    await next
    expect(store.targetFirmwareVersion).toBe(first.version)

    const empty = store.updateAvailableFirmwareInfos()
    resolve([])
    await empty
    expect(store.targetFirmwareVersion).toBeNull()
  } finally {
    Object.defineProperty(globalThis, 'window', { configurable: true, value: previousWindow })
  }
})
