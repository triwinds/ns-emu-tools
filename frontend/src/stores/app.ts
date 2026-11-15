// Utilities
import { defineStore } from 'pinia'
import { useConsoleDialogStore } from './ConsoleDialogStore'
import { getAvailableFirmwareInfos, getGameData, type FirmwareInfo } from '../utils/tauri'

const firmwareRequests = new WeakMap<object, Promise<void>>()

export const useAppStore = defineStore('app', {
  state: () => ({
    targetFirmwareVersion: null as string | null,
    availableFirmwareInfos: [] as FirmwareInfo[],
    gameData: {} as {[key: string]: string}
  }),
  getters: {
    gameDataInited(state) {
        return Object.keys(state.gameData).length !== 0
    }
  },
  actions: {
    updateAvailableFirmwareInfos() {
      const inFlight = firmwareRequests.get(this)
      if (inFlight) return inFlight

      const request = getAvailableFirmwareInfos()
        .then(infos => {
          const selection = this.targetFirmwareVersion
          this.availableFirmwareInfos = infos
          this.targetFirmwareVersion = infos.some(info => info.version === selection)
            ? selection
            : infos[0]?.version ?? null
        })
        .catch(error => {
          const cds = useConsoleDialogStore()
          cds.appendConsoleMessage('固件信息加载异常: ' + error)
          console.error('获取固件信息失败:', error)
        })
        .finally(() => { firmwareRequests.delete(this) })
      firmwareRequests.set(this, request)
      return request
    },
    async loadGameData() {
      if (this.gameDataInited && !('unknown' in this.gameData)) {
          return this.gameData
      }
      try {
        const gameData = await getGameData()
        this.gameData = gameData && Object.keys(gameData).length > 0 ? gameData : {'unknown': 'unknown'}
        return this.gameData
      } catch (error) {
        console.error('获取游戏数据失败:', error)
        this.gameData = {'unknown': 'unknown'}
        return this.gameData
      }
    }
  }
})
