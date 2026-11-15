<template>
  <SimplePage>
    <div class="emulator-page">
      <header class="page-header">
        <div>
          <h1 class="page-title text-primary">模拟器管理</h1>
          <p class="section-description">管理 {{ selectedEmulatorName }} 模拟器的安装、版本和运行</p>
        </div>
        <v-select
          :model-value="selectedBranch"
          :items="availableBranch"
          item-title="text"
          item-value="value"
          label="模拟器分支"
          variant="outlined"
          density="compact"
          color="primary"
          hide-details
          class="branch-select"
          :disabled="isRunningInstall"
          @update:model-value="switchRyujinxBranch"
        >
          <template #selection>
            <span>{{ selectedBranchLabel }}</span>
          </template>
        </v-select>
      </header>

      <v-card class="management-card" variant="elevated">
        <div class="emulator-identity">
          <div class="identity-title">
            <v-img src="@/assets/ryujinx.webp" width="48" height="48" class="emulator-logo" />
            <div>
              <h2 class="emulator-name">{{ selectedEmulatorName }}</h2>
              <p class="section-description">Nintendo Switch 模拟器</p>
            </div>
          </div>
          <v-btn
            color="primary"
            variant="flat"
            size="large"
            :prepend-icon="mdiPlay"
            :disabled="isRunningInstall"
            class="launch-button"
            @click="startRyujinx"
          >启动模拟器</v-btn>
        </div>

        <v-divider class="card-divider" />

        <div class="path-row">
          <h3 class="row-title">安装文件夹</h3>
          <v-autocomplete
            v-model="selectedRyujinxPath"
            :items="historyPathList"
            label="安装目录"
            variant="outlined"
            density="compact"
            color="primary"
            hide-details
            :disabled="isRunningInstall"
            class="path-input"
            @update:model-value="updateRyujinxPathFunc"
          >
            <template #item="{ props, item }">
              <v-list-item v-bind="props" :title="item.raw">
                <template #append>
                  <v-btn
                    v-if="selectedRyujinxPath !== item.raw"
                    color="error"
                    size="small"
                    icon
                    variant="text"
                    :aria-label="`删除历史路径 ${item.raw}`"
                    @click.stop="deleteHistoryPath(item.raw)"
                  >
                    <v-icon size="small" :icon="mdiTrashCanOutline" />
                  </v-btn>
                </template>
              </v-list-item>
            </template>
          </v-autocomplete>
          <v-btn color="secondary" variant="outlined" :disabled="isRunningInstall" @click="askAndUpdateRyujinxPath">
            修改路径
          </v-btn>
        </div>

        <div class="version-grid">
          <section class="version-section">
            <h3 class="row-title">当前已安装版本</h3>
            <p class="version-value">
              <span
                class="status-dot"
                :class="configStore.config.ryujinx.version ? 'bg-success' : 'bg-warning'"
                aria-hidden="true"
              />
              <span class="version-text">{{ configStore.config.ryujinx.version || '未识别' }}</span>
            </p>
            <div class="version-actions">
              <p class="section-description">
                {{ configStore.config.ryujinx.version ? '可重新检测当前模拟器版本。' : '未识别当前模拟器版本，可尝试重新检测。' }}
              </p>
              <v-btn color="secondary" variant="outlined" :disabled="isRunningInstall" @click="detectRyujinxVersion">
                重新检测
              </v-btn>
            </div>
          </section>

          <section class="version-section latest-version">
            <h3 class="row-title">最新 {{ selectedEmulatorName }} 版本</h3>
            <p class="version-value version-text">{{ latestRyujinxVersion }}</p>
            <ChangeLogDialog>
              <template #activator="{ props }">
                <v-btn v-bind="props" color="secondary" variant="outlined" @click="loadChangeLog">
                  查看更新日志
                </v-btn>
              </template>
              <template #content>
                <div v-html="changeLogHtml" />
              </template>
            </ChangeLogDialog>
          </section>
        </div>
      </v-card>

      <header class="component-header">
        <h2 class="page-title text-primary">组件管理</h2>
        <p class="section-description">管理模拟器版本与固件</p>
      </header>

      <v-card class="management-card" variant="elevated">
        <div class="install-row">
          <div>
            <h3 class="row-title">模拟器版本安装</h3>
            <p class="section-description">安装指定版本的 {{ selectedEmulatorName }} 模拟器。</p>
          </div>
          <div class="install-controls">
            <v-text-field
              v-model="targetRyujinxVersion"
              label="安装版本"
              variant="outlined"
              density="compact"
              color="primary"
              hide-details
              class="version-input"
              :disabled="isRunningInstall || isLoadingRyujinxVersions"
              :loading="isLoadingRyujinxVersions"
            />
            <v-btn
              color="info"
              variant="flat"
              :disabled="isRunningInstall || !installTarget"
              @click="installRyujinx"
            >安装模拟器</v-btn>
          </div>
        </div>

        <v-divider class="card-divider" />

        <div class="install-row">
          <div>
            <h3 class="row-title">固件管理</h3>
            <p class="section-description">安装或更新 Nintendo Switch 固件。</p>
          </div>
          <div class="firmware-controls">
            <div class="firmware-status">
              <p class="section-description">当前版本</p>
              <p class="firmware-version">
                <span
                  class="status-dot"
                  :class="configStore.config.ryujinx.firmware ? 'bg-success' : 'bg-warning'"
                  aria-hidden="true"
                />
                <span class="version-text">{{ configStore.config.ryujinx.firmware || '未识别' }}</span>
              </p>
              <v-tooltip text="重新检测固件版本，需先安装密钥" location="top">
                <template #activator="{ props }">
                  <v-btn v-bind="props" color="secondary" variant="outlined" :disabled="isRunningInstall" @click="detectFirmwareVersion">
                    重新检测
                  </v-btn>
                </template>
              </v-tooltip>
            </div>
            <div class="install-controls">
              <v-autocomplete
                v-model="appStore.targetFirmwareVersion"
                :items="appStore.availableFirmwareInfos"
                item-title="name"
                item-value="version"
                label="安装固件版本"
                variant="outlined"
                density="compact"
                color="primary"
                hide-details
                :disabled="isRunningInstall"
              />
              <v-btn color="info" variant="flat" :disabled="isRunningInstall" @click="firmwareInstallationWarningDialog = true">
                安装固件
              </v-btn>
            </div>
          </div>
        </div>

        <v-divider class="card-divider" />

        <footer class="component-footer">
          <p class="section-description firmware-note">
            <v-icon :icon="mdiInformationOutline" size="20" />
            能正常运行游戏时，无需更新固件。
          </p>
          <p class="section-description">
            安装或更新固件后，请安装对应密钥。
            <router-link to="/keys" class="keys-link text-accent">密钥管理</router-link>
          </p>
        </footer>
      </v-card>
    </div>
    <v-dialog v-model="firmwareInstallationWarningDialog" max-width="800">
      <v-card>
        <dialog-title>
          安装前必读
        </dialog-title>
        <MarkdownContentBox :content="firmwareWarningMsg"/>

        <v-divider></v-divider>

        <v-card-actions>
          <v-spacer></v-spacer>
          <v-btn
              color="primary"
              variant="text"
              @click="firmwareInstallationWarningDialog = false"
          >
            取消安装
          </v-btn>
          <v-btn
              color="primary"
              variant="text"
              @click="installFirmware"
          >
            安装固件
          </v-btn>
        </v-card-actions>
      </v-card>
    </v-dialog>
  </SimplePage>
</template>

<script setup lang="ts">
import {computed, onBeforeMount, onUnmounted, ref} from "vue";
import {useConsoleDialogStore} from "@/stores/ConsoleDialogStore";
import {useConfigStore} from "@/stores/ConfigStore";
import {useEmulatorReleases} from "@/utils/emulatorReleases";
import {useAppStore} from "@/stores/app";
import markdown from "@/utils/markdown";
import {mdiInformationOutline, mdiPlay, mdiTrashCanOutline} from "@mdi/js";
import ChangeLogDialog from "@/components/ChangeLogDialog.vue";
import SimplePage from "@/components/SimplePage.vue";
import MarkdownContentBox from "@/components/MarkdownContentBox.vue";
import DialogTitle from "@/components/DialogTitle.vue";
import {
  updateLastOpenEmuPage,
  getAllRyujinxVersions,
  loadHistoryPath,
  updateRyujinxPath,
  deleteHistoryPath as deleteHistoryPathApi,
  detectRyujinxVersion as detectRyujinxVersionApi,
  installRyujinx as installRyujinxApi,
  installFirmwareToRyujinx,
  askAndUpdateRyujinxPath as askAndUpdateRyujinxPathApi,
  startRyujinx as startRyujinxApi,
  detectFirmwareVersion as detectFirmwareVersionApi,
  getRyujinxChangeLogs
} from "@/utils/tauri";

let historyPathList = ref<string[]>([])
let selectedRyujinxPath = ref('')
let isRunningInstall = ref(false)
let firmwareWarningMsg = ref(`一般来说，更新固件并不会改善你的游戏体验。只要你的模拟器能够正常识别游戏，并且游戏内的字体显示正常，
那么你就不需要更新固件。其他问题，比如游戏内材质错误、帧率低等问题与固件无关，可以通过更换模拟器版本或者使用 mod 来解决。
`)
let firmwareInstallationWarningDialog = ref(false)
let availableBranch = ref([
  {
    text: 'Ryubing/Ryujinx 正式版',
    value: 'mainline'
  }, {
    text: 'Ryubing/Ryujinx Canary 版',
    value: 'canary'
  }, {
    text: 'Ryujinx Nextendo 版',
    value: 'nextendo'
  }
])
let selectedBranch = ref('')
const selectedEmulatorName = computed(() => {
  if (selectedBranch.value === 'nextendo') return 'Ryujinx Nextendo'
  return selectedBranch.value === 'canary' ? 'Ryujinx Canary' : 'Ryujinx'
})
const selectedBranchLabel = computed(() =>
  availableBranch.value.find(branch => branch.value === selectedBranch.value)?.text ?? 'Ryujinx 正式版'
)
const cds = useConsoleDialogStore()
const configStore = useConfigStore()
const appStore = useAppStore()

function showNotice(type: 'info' | 'success' | 'warning' | 'error', content: string, persistent = type === 'error') {
  window.$bus.emit('showNotifyMessage', {
    type,
    content,
    persistent,
  })
}

const releases = useEmulatorReleases({
  branch: selectedBranch,
  loadVersions: getAllRyujinxVersions,
  loadLog: getRyujinxChangeLogs,
  renderLog: markdown.parse,
  onVersionError(error) {
    if (error === undefined) {
      cds.appendConsoleMessage('ryujinx 版本信息加载异常.')
    } else {
      cds.appendConsoleMessage('ryujinx 版本信息加载异常: ' + error)
      console.error('获取 Ryujinx 版本信息失败:', error)
    }
  },
  onLogError(error) {
    console.error('加载变更日志失败:', error)
  },
})
const {
  loading: isLoadingRyujinxVersions,
  failed: ryujinxVersionsLoadFailed,
  targetVersion: targetRyujinxVersion,
  changeLogHtml,
  installTarget,
  refreshLog: loadChangeLog,
} = releases
const latestRyujinxVersion = computed(() =>
  ryujinxVersionsLoadFailed.value ? '加载失败' : releases.versions.value[0] ?? '加载中'
)
let context = 0
let unmounted = false
let pathChanges = Promise.resolve()

function beginContext() {
  const request = ++context
  releases.invalidate()
  return () => !unmounted && request === context
}

onBeforeMount(async () => {
  const isCurrent = beginContext()
  await configStore.reloadConfig(isCurrent)
  await loadHistoryPathList()
  if (!isCurrent()) return
  appStore.updateAvailableFirmwareInfos()
  selectedRyujinxPath.value = configStore.config.ryujinx.path
  selectedBranch.value = configStore.config.ryujinx.branch
  void releases.refreshVersions()
  updateLastOpenEmuPage('ryujinx')
})

onUnmounted(() => {
  unmounted = true
  beginContext()
})

async function loadHistoryPathList() {
  try {
    const paths = await loadHistoryPath('ryujinx')
    historyPathList.value = paths
  } catch (error) {
    console.error('加载历史路径失败:', error)
  }
}

async function updateRyujinxPathFunc() {
  const path = selectedRyujinxPath.value
  await changeRyujinxPath(() => updateRyujinxPath(path), false)
}

async function changeRyujinxPath(
  update: () => Promise<{ code: number; msg?: string }>,
  keepBranchIfUnchanged: boolean,
) {
  const isCurrent = beginContext()
  try {
    const queued = pathChanges.then(update)
    pathChanges = queued.then(() => {}, () => {})
    const response = await queued
    if (!isCurrent()) return
    if (response.code !== 0) throw new Error(response.msg || '更新路径失败')
    const oldBranch = configStore.config.ryujinx.branch
    if (await configStore.reloadConfig(isCurrent) && isCurrent()) {
      const { branch, path } = configStore.config.ryujinx
      selectedRyujinxPath.value = path
      if (!keepBranchIfUnchanged || branch !== oldBranch) selectedBranch.value = branch
      void releases.refreshVersions()
      await loadHistoryPathList()
      if (keepBranchIfUnchanged) cds.appendConsoleMessage(response.msg || '路径更新成功')
    }
  } catch (error) {
    if (!isCurrent()) return
    console.error('更新 Ryujinx 路径失败:', error)
    cds.appendConsoleMessage((keepBranchIfUnchanged ? '操作取消或失败: ' : '更新路径失败: ') + error)
    selectedRyujinxPath.value = configStore.config.ryujinx.path
    void releases.refreshVersions()
  }
}

async function deleteHistoryPath(targetPath: string) {
  try {
    await deleteHistoryPathApi('ryujinx', targetPath)
    await loadHistoryPathList()
  } catch (error) {
    console.error('删除历史路径失败:', error)
  }
}

async function detectRyujinxVersion() {
  const currentContext = context
  const isCurrent = () => !unmounted && currentContext === context
  try {
    const data = await detectRyujinxVersionApi()
    if (data.code === 0) {
      if (await configStore.reloadConfig(isCurrent) && isCurrent()) {
        beginContext()
        selectedBranch.value = configStore.config.ryujinx.branch
        void releases.refreshVersions()
      }
      cds.appendConsoleMessage('Ryujinx 版本检测完成')
    } else {
      cds.appendConsoleMessage('检测 Ryujinx 版本时发生异常')
    }
  } catch (error) {
    console.error('检测 Ryujinx 版本失败:', error)
    cds.appendConsoleMessage('检测 Ryujinx 版本时发生异常: ' + error)
  }
}

async function installRyujinx() {
  const target = installTarget.value
  if (!target || isRunningInstall.value) return
  const currentContext = context
  const isCurrent = () => !unmounted && currentContext === context
  isRunningInstall.value = true
  try {
    const resp = await installRyujinxApi(target.version, target.branch)
    isRunningInstall.value = false
    cds.appendConsoleMessage(resp.msg || '安装完成')
    if (resp.code === 0) {
      void configStore.reloadConfig(isCurrent)
    }
  } catch (error) {
    isRunningInstall.value = false
    // 错误消息已经通过 notify_message 事件发送，不需要在这里重复显示
    console.error('安装 Ryujinx 失败:', error)
  }
}

async function installFirmware() {
  isRunningInstall.value = true
  firmwareInstallationWarningDialog.value = false

  try {
    const resp = await installFirmwareToRyujinx(appStore.targetFirmwareVersion)
    if (resp.code === 0) {
      configStore.reloadConfig()
    }
  } catch (error) {
    console.error('安装固件失败:', error)
  } finally {
    isRunningInstall.value = false
  }
}

async function askAndUpdateRyujinxPath() {
  cds.cleanMessages()
  cds.appendConsoleMessage('=============================================')
  cds.appendConsoleMessage('选择的目录将作为存放模拟器的根目录')
  cds.appendConsoleMessage('建议新建目录单独存放')
  cds.appendConsoleMessage('=============================================')
  showNotice('info', '选择的目录将作为存放模拟器的根目录，建议新建目录单独存放', false)
  await changeRyujinxPath(askAndUpdateRyujinxPathApi, true)
}

async function startRyujinx() {
  try {
    const data = await startRyujinxApi()
    if (data.code === 0) {
      cds.appendConsoleMessage('Ryujinx 启动成功')
    } else {
      cds.appendConsoleMessage('Ryujinx 启动失败: ' + (data.msg || ''))
    }
  } catch (error) {
    console.error('启动 Ryujinx 失败:', error)
    cds.appendConsoleMessage('Ryujinx 启动失败: ' + error)
  }
}

async function detectFirmwareVersion() {
  try {
    await detectFirmwareVersionApi('ryujinx')
    await configStore.reloadConfig()
  } catch (error) {
    console.error('检测固件版本失败:', error)
  }
}

async function switchRyujinxBranch(value: string) {
  selectedBranch.value = value
  const isCurrent = beginContext()
  await pathChanges
  await configStore.reloadConfig(isCurrent)
  if (isCurrent()) {
    selectedRyujinxPath.value = configStore.config.ryujinx.path
    await releases.refreshVersions()
  }
}

</script>

<style scoped src="@/styles/emulator-management.css"></style>
