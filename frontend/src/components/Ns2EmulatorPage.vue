<script setup lang="ts">
import { mdiOpenInNew, mdiPlay, mdiRefresh } from '@mdi/js'
import { open } from '@tauri-apps/plugin-dialog'
import { computed, onMounted, ref } from 'vue'
import ChangeLogDialog from '@/components/ChangeLogDialog.vue'
import SimplePage from '@/components/SimplePage.vue'
import markdown from '@/utils/markdown'
import {
  extractErrorMessage, getNs2Changelog, getNs2Status, getNs2Versions, installNs2Version,
  openUrl, startNs2, updateLastOpenEmuPage, updateNs2InstallParent,
  type Ns2Emulator, type Ns2Status,
} from '@/utils/tauri'

const { emulator } = defineProps<{ emulator: Ns2Emulator }>()
const { name, repository } = {
  lichii: { name: 'Lichii', repository: 'zortos293/Lichii' },
  eglantine: { name: 'Eglantine', repository: 'Eglantine-Community/Eglantine' },
}[emulator]

const status = ref<Ns2Status>()
const versions = ref<string[]>([])
const selectedVersion = ref('')
const versionError = ref('')
const changeLog = ref('')
const loadingVersions = ref(false)
const busy = ref(false)
const installedVersion = computed(() => {
  if (!status.value) return '—'
  if (!status.value.installed) return '未安装'
  return status.value.installedVersion ?? '版本未知'
})
const canInstall = computed(() =>
  status.value?.platformSupported && !busy.value && !loadingVersions.value && !!selectedVersion.value,
)

onMounted(() => {
  void updateLastOpenEmuPage(`ns2/${emulator}`).catch(() => {})
  void refreshStatus().then(() => {
    if (status.value?.platformSupported) void refreshVersions()
  })
})

async function refreshStatus() {
  await runAction(async () => { status.value = await getNs2Status(emulator) })
}

async function refreshVersions() {
  if (loadingVersions.value || busy.value) return
  loadingVersions.value = true
  versionError.value = ''
  try {
    const releases = await getNs2Versions(emulator)
    versions.value = releases
    if (!releases.includes(selectedVersion.value)) selectedVersion.value = releases[0] ?? ''
  } catch (error) {
    versionError.value = extractErrorMessage(error)
  } finally {
    loadingVersions.value = false
  }
}

async function refreshLog() {
  const version = selectedVersion.value
  if (!version) return
  changeLog.value = '<p>加载中...</p>'
  try {
    const text = await getNs2Changelog(emulator, version)
    if (version === selectedVersion.value) changeLog.value = markdown.parse(text || '此版本没有更新日志。')
  } catch {
    if (version === selectedVersion.value) changeLog.value = '<p>更新日志加载失败。</p>'
  }
}

async function runAction(action: () => Promise<void>) {
  if (busy.value) return
  busy.value = true
  try {
    await action()
  } catch {
    // The Tauri command wrapper reports errors to the application.
  } finally {
    busy.value = false
  }
}

async function choosePath() {
  await runAction(async () => {
    const path = await open({ directory: true, multiple: false, title: `选择 ${name} 安装位置` })
    if (path) status.value = await updateNs2InstallParent(emulator, path)
  })
}

async function install() {
  if (!canInstall.value) return
  const version = selectedVersion.value
  await runAction(async () => {
    try {
      await installNs2Version(emulator, version)
    } finally {
      status.value = await getNs2Status(emulator)
    }
  })
}
</script>

<template>
  <SimplePage>
    <div class="emulator-page">
      <header class="page-header">
        <div>
          <h1 class="page-title text-primary">{{ name }}</h1>
          <p class="section-description">Nintendo Switch 2 模拟器</p>
        </div>
        <v-btn variant="text" :append-icon="mdiOpenInNew" @click="openUrl(`https://github.com/${repository}`)">
          源码仓库
        </v-btn>
      </header>

      <v-card class="management-card" variant="elevated">
        <div class="path-row">
          <h2 class="row-title">安装目录</h2>
          <v-text-field
            :model-value="status?.path"
            aria-label="安装目录"
            class="path-input"
            variant="outlined"
            density="compact"
            hide-details
            readonly
          />
          <v-btn variant="outlined" color="secondary" :disabled="busy" @click="choosePath">
            修改路径
          </v-btn>
        </div>
        <p class="section-description mt-2">将在所选位置下使用 {{ name }} 文件夹。</p>

        <div class="version-grid">
          <section class="version-section">
            <h2 class="row-title">当前已安装版本</h2>
            <p class="version-value version-text">{{ installedVersion }}</p>
            <div class="version-actions">
              <v-btn color="primary" :prepend-icon="mdiPlay" :disabled="busy || !status?.installed"
                @click="runAction(() => startNs2(emulator))">
                启动模拟器
              </v-btn>
              <v-btn variant="text" :disabled="busy" @click="refreshStatus">重新检测</v-btn>
            </div>
          </section>

          <section class="version-section latest-version">
            <h2 class="row-title">安装版本</h2>
            <template v-if="status?.platformSupported">
              <div class="install-controls ns2-install-controls">
                <v-select
                  v-model="selectedVersion"
                  :items="versions"
                  aria-label="安装版本"
                  variant="outlined"
                  density="compact"
                  hide-details
                  :loading="loadingVersions"
                  :disabled="busy || loadingVersions || !versions.length"
                />
                <v-btn color="info" :disabled="!canInstall" @click="install">安装模拟器</v-btn>
              </div>
              <p v-if="versionError" class="section-description mt-2" role="alert">{{ versionError }}</p>
              <p v-else-if="!loadingVersions && !versions.length" class="section-description mt-2">没有可用版本。</p>
              <div class="version-actions mt-2">
                <v-btn variant="text" :prepend-icon="mdiRefresh" :disabled="busy || loadingVersions" @click="refreshVersions">
                  刷新版本
                </v-btn>
                <ChangeLogDialog>
                  <template #activator="{ props }">
                    <v-btn v-bind="props" variant="text" :disabled="!selectedVersion" @click="refreshLog">
                      查看更新日志
                    </v-btn>
                  </template>
                  <template #content><div v-html="changeLog" /></template>
                </ChangeLogDialog>
              </div>
            </template>
            <p v-else-if="status" class="section-description">当前系统或架构没有可用的安装包。</p>
          </section>
        </div>
      </v-card>
    </div>
  </SimplePage>
</template>

<style scoped src="@/styles/emulator-management.css"></style>

<style scoped>
@container (min-width: 561px) and (max-width: 740px) {
  .ns2-install-controls {
    grid-template-columns: minmax(0, 1fr);
  }
}
</style>
