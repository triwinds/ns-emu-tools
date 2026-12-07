<script setup lang="ts">
import {
  mdiAlertCircleOutline, mdiDownload, mdiFileDocumentOutline, mdiFolderOpenOutline,
  mdiGithub, mdiMonitor, mdiOpenInNew, mdiPackageVariantClosed, mdiPlay, mdiRefresh,
} from '@mdi/js'
import { open } from '@tauri-apps/plugin-dialog'
import { computed, onMounted, ref } from 'vue'
import ChangeLogDialog from '@/components/ChangeLogDialog.vue'
import markdown from '@/utils/markdown'
import { ns2Emulators } from '@/utils/ns2Emulators'
import {
  extractErrorMessage, getNs2Changelog, getNs2Status, getNs2Versions, installNs2Version,
  openUrl, startNs2, updateLastOpenEmuPage, updateNs2InstallParent,
  type Ns2Emulator, type Ns2Status,
} from '@/utils/tauri'

const { emulator } = defineProps<{ emulator: Ns2Emulator }>()
const { name, repository, icon } = ns2Emulators[emulator]

type Action = 'detect' | 'choosePath' | 'install' | 'launch'

const status = ref<Ns2Status>()
const statusError = ref('')
const versions = ref<string[]>([])
const selectedVersion = ref('')
const versionError = ref('')
const loadingVersions = ref(false)
const activeAction = ref<Action>()
const logVersion = ref('')
const logHtml = ref('')
const logState = ref<'loading' | 'ready' | 'empty' | 'error'>('loading')
let logRequest = 0

const installedVersion = computed(() => {
  if (!status.value) return statusError.value ? '检测失败' : '正在检测…'
  if (!status.value.installed) return '未安装'
  return status.value.installedVersion || '版本未知'
})
const canInstall = computed(() =>
  status.value?.platformSupported && !activeAction.value && !loadingVersions.value && !!selectedVersion.value,
)
const reinstall = computed(() =>
  status.value?.installed && status.value.installedVersion === selectedVersion.value,
)

onMounted(() => {
  void updateLastOpenEmuPage(`ns2/${emulator}`).catch(() => {})
  void refreshStatus()
})

async function readStatus() {
  statusError.value = ''
  try {
    status.value = await getNs2Status(emulator)
  } catch (error) {
    statusError.value = extractErrorMessage(error) || '请重新检测安装状态。'
  }
}

async function refreshStatus() {
  const hadSupportedPlatform = status.value?.platformSupported
  await runAction('detect', readStatus)
  if (!hadSupportedPlatform && status.value?.platformSupported) await refreshVersions()
}

async function refreshVersions() {
  if (loadingVersions.value || activeAction.value) return
  loadingVersions.value = true
  versionError.value = ''
  try {
    const releases = await getNs2Versions(emulator)
    versions.value = releases
    if (!releases.includes(selectedVersion.value)) selectedVersion.value = releases[0] ?? ''
  } catch (error) {
    versionError.value = extractErrorMessage(error) || '请稍后重试。'
  } finally {
    loadingVersions.value = false
  }
}

async function refreshLog(version = selectedVersion.value) {
  if (!version) return
  const request = ++logRequest
  logVersion.value = version
  logState.value = 'loading'
  try {
    const text = await getNs2Changelog(emulator, version)
    if (request !== logRequest) return
    logHtml.value = markdown.parse(text)
    logState.value = logHtml.value.trim() ? 'ready' : 'empty'
  } catch {
    if (request === logRequest) logState.value = 'error'
  }
}

async function runAction(action: Action, handler: () => Promise<void>) {
  if (activeAction.value) return
  activeAction.value = action
  try {
    await handler()
  } catch {
    // The Tauri command wrapper reports errors to the application.
  } finally {
    activeAction.value = undefined
  }
}

async function choosePath() {
  const hadSupportedPlatform = status.value?.platformSupported
  await runAction('choosePath', async () => {
    const path = await open({ directory: true, multiple: false, title: `选择 ${name} 安装位置` })
    if (!path) return
    status.value = await updateNs2InstallParent(emulator, path)
    statusError.value = ''
  })
  if (!hadSupportedPlatform && status.value?.platformSupported) await refreshVersions()
}

async function install() {
  if (!canInstall.value) return
  const version = selectedVersion.value
  await runAction('install', async () => {
    try {
      await installNs2Version(emulator, version)
    } finally {
      await readStatus()
    }
  })
}

function launch() {
  if (status.value?.installed) void runAction('launch', () => startNs2(emulator))
}
</script>

<template>
  <div class="ns2-page">
    <header class="emulator-banner">
      <div class="banner-identity">
        <img
          :src="icon"
          alt=""
          class="banner-icon"
          width="68"
          height="68"
        >
        <div>
          <h1>{{ name }}</h1>
          <p>Nintendo Switch 2 模拟器</p>
        </div>
      </div>
      <div
        class="handheld"
        aria-hidden="true"
      >
        <span class="handheld-grip handheld-grip--left" />
        <span class="handheld-screen" />
        <span class="handheld-grip handheld-grip--right" />
      </div>
      <v-btn
        class="repository-button"
        variant="text"
        :prepend-icon="mdiGithub"
        :append-icon="mdiOpenInNew"
        @click="openUrl(`https://github.com/${repository}`)"
      >
        源码仓库
      </v-btn>
    </header>

    <div class="management">
      <section
        class="management-section"
        aria-labelledby="ns2-local-title"
      >
        <div class="section-header">
          <span class="section-icon"><v-icon
            :icon="mdiMonitor"
            size="20"
          /></span>
          <h2 id="ns2-local-title">
            本机安装
          </h2>
        </div>

        <div
          class="local-status"
          aria-live="polite"
        >
          <div
            class="status-label"
            :class="{ 'status-label--installed': status?.installed }"
          >
            <span />
            {{ status?.installed ? '已安装版本' : '安装状态' }}
          </div>
          <p
            class="status-value"
            :class="{ 'version-tag': status?.installedVersion }"
          >
            {{ installedVersion }}
          </p>
          <p
            v-if="statusError"
            class="feedback feedback--error"
            role="alert"
          >
            {{ statusError }}
          </p>
          <p
            v-else-if="status && !status.installed && status.platformSupported"
            class="feedback"
          >
            安装一个版本后即可启动。
          </p>
        </div>

        <div class="section-actions">
          <v-btn
            color="primary"
            variant="flat"
            :prepend-icon="mdiPlay"
            :loading="activeAction === 'launch'"
            :disabled="!!activeAction || !status?.installed"
            @click="launch"
          >
            启动模拟器
          </v-btn>
          <v-btn
            variant="text"
            :prepend-icon="mdiRefresh"
            :loading="activeAction === 'detect'"
            :disabled="!!activeAction"
            @click="refreshStatus"
          >
            重新检测
          </v-btn>
        </div>
      </section>

      <section
        class="management-section releases-section"
        aria-labelledby="ns2-releases-title"
      >
        <div class="section-header">
          <span class="section-icon"><v-icon
            :icon="mdiPackageVariantClosed"
            size="20"
          /></span>
          <h2 id="ns2-releases-title">
            可安装版本
          </h2>
          <v-btn
            v-if="status?.platformSupported"
            class="refresh-button"
            variant="text"
            :prepend-icon="mdiRefresh"
            :loading="loadingVersions"
            :disabled="!!activeAction || loadingVersions"
            @click="refreshVersions"
          >
            刷新版本
          </v-btn>
        </div>

        <template v-if="status?.platformSupported">
          <div class="release-selection">
            <v-select
              v-model="selectedVersion"
              class="version-picker"
              :items="versions"
              label="选择版本"
              variant="outlined"
              density="compact"
              hide-details
              :loading="loadingVersions"
              :disabled="!!activeAction || loadingVersions || !versions.length"
            />
            <div
              v-if="versionError"
              class="feedback feedback--error"
              role="alert"
            >
              {{ versions.length ? '刷新失败，仍可使用已加载的版本。' : '版本加载失败。' }}
              <span>{{ versionError }}</span>
            </div>
            <p
              v-else-if="loadingVersions"
              class="feedback"
              role="status"
            >
              正在获取可安装版本…
            </p>
            <p
              v-else-if="!versions.length"
              class="feedback"
              role="status"
            >
              暂无适用于当前系统的版本。
            </p>
          </div>

          <div class="section-actions">
            <v-btn
              color="primary"
              :variant="status.installed ? 'tonal' : 'flat'"
              :prepend-icon="mdiDownload"
              :disabled="!canInstall"
              :loading="activeAction === 'install'"
              @click="install"
            >
              {{ reinstall ? '重新安装' : '下载安装' }}
            </v-btn>
            <ChangeLogDialog>
              <template #activator="{ props }">
                <v-btn
                  v-bind="props"
                  variant="text"
                  :prepend-icon="mdiFileDocumentOutline"
                  :disabled="!selectedVersion || loadingVersions"
                  @click="refreshLog()"
                >
                  更新日志
                </v-btn>
              </template>
              <template #content>
                <div class="release-log">
                  <p class="log-version version-tag">
                    {{ logVersion }}
                  </p>
                  <p
                    v-if="logState === 'loading'"
                    role="status"
                  >
                    正在加载更新日志…
                  </p>
                  <template v-else-if="logState === 'error'">
                    <p
                      class="feedback feedback--error"
                      role="alert"
                    >
                      更新日志加载失败。
                    </p>
                    <v-btn
                      variant="text"
                      :prepend-icon="mdiRefresh"
                      @click="refreshLog(logVersion)"
                    >
                      重试
                    </v-btn>
                  </template>
                  <p v-else-if="logState === 'empty'">
                    此版本没有更新日志。
                  </p>
                  <!-- eslint-disable vue/no-v-html -- markdown.parse sanitizes release HTML. -->
                  <div
                    v-else
                    class="log-content"
                    v-html="logHtml"
                  />
                  <!-- eslint-enable vue/no-v-html -->
                </div>
              </template>
            </ChangeLogDialog>
          </div>
        </template>
        <p
          v-else
          class="release-unavailable feedback"
          aria-live="polite"
        >
          <v-icon
            v-if="status"
            :icon="mdiAlertCircleOutline"
            size="20"
          />
          {{ status ? '当前系统或架构没有可用的安装包。' : '检测安装状态后可查看版本。' }}
        </p>
      </section>

      <section
        class="directory"
        aria-labelledby="ns2-directory-title"
      >
        <span class="section-icon"><v-icon
          :icon="mdiFolderOpenOutline"
          size="20"
        /></span>
        <div class="directory-content">
          <h2 id="ns2-directory-title">
            安装目录
          </h2>
          <p
            v-if="status"
            class="directory-path"
            :title="status.path"
          >
            {{ status.path }}
          </p>
          <p
            v-else
            class="feedback"
          >
            {{ statusError ? '无法读取安装目录' : '正在读取安装目录…' }}
          </p>
          <p class="directory-hint">
            选择上级目录后，工具会在其中使用 {{ name }} 文件夹。
          </p>
        </div>
        <v-btn
          class="directory-button"
          variant="outlined"
          :loading="activeAction === 'choosePath'"
          :disabled="!!activeAction"
          @click="choosePath"
        >
          更改目录
        </v-btn>
      </section>
    </div>
  </div>
</template>

<style scoped src="@/styles/ns2-emulator.css"></style>
