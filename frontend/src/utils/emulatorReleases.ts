import { computed, ref, type Ref } from 'vue'
import type { ApiResponse } from './tauri'

type IsCurrent = () => boolean
type Load<T> = (branch: string, isCurrent: IsCurrent) => Promise<ApiResponse<T>>

function createRequestScope(branch: Ref<string>) {
  let sequence = 0
  return {
    begin() {
      const requestedBranch = branch.value
      const request = ++sequence
      return {
        branch: requestedBranch,
        isCurrent: () => request === sequence && requestedBranch === branch.value,
      }
    },
    invalidate() {
      sequence++
    },
  }
}

export function useEmulatorReleases(options: {
  branch: Ref<string>
  isAvailable?: (branch: string) => boolean
  loadVersions: Load<string[]>
  loadLog: Load<string>
  renderLog: (markdown: string) => string
  onVersionError: (error?: unknown) => void
  onLogError?: (error: unknown) => void
}) {
  const versionsRequest = createRequestScope(options.branch)
  const logRequest = createRequestScope(options.branch)
  const available = computed(() => options.isAvailable?.(options.branch.value) ?? true)
  const versions = ref<string[]>([])
  const targetVersion = ref('')
  const versionsBranch = ref<string | null>(null)
  const loading = ref(false)
  const failed = ref(false)
  const changeLogHtml = ref('<p>加载中...</p>')
  const installTarget = computed(() => {
    const version = targetVersion.value
    if (!available.value || loading.value || versionsBranch.value !== options.branch.value ||
      !version.trim() || version === '加载失败') return null
    return { branch: versionsBranch.value, version }
  })

  function invalidate() {
    versionsRequest.invalidate()
    logRequest.invalidate()
    versionsBranch.value = null
    versions.value = []
    failed.value = false
    loading.value = false
    targetVersion.value = available.value ? '' : '项目已被关闭'
    changeLogHtml.value = '<p>加载中...</p>'
  }

  async function refreshVersions() {
    const { branch, isCurrent } = versionsRequest.begin()
    versions.value = []
    versionsBranch.value = null
    failed.value = false
    loading.value = available.value
    targetVersion.value = available.value ? '加载中...' : '项目已被关闭'
    if (!available.value) return

    try {
      const response = await options.loadVersions(branch, isCurrent)
      if (!isCurrent()) return
      if (response.code === 0) {
        versions.value = response.data ?? []
        targetVersion.value = versions.value[0] ?? ''
      } else {
        options.onVersionError()
        failed.value = true
        targetVersion.value = '加载失败'
      }
    } catch (error) {
      if (!isCurrent()) return
      options.onVersionError(error)
      failed.value = true
      targetVersion.value = '加载失败'
    } finally {
      if (isCurrent()) {
        // The version field also accepts versions entered manually.
        versionsBranch.value = branch
        loading.value = false
      }
    }
  }

  async function refreshLog() {
    if (!available.value) return
    const { branch, isCurrent } = logRequest.begin()
    changeLogHtml.value = '<p>加载中...</p>'
    try {
      const response = await options.loadLog(branch, isCurrent)
      if (isCurrent()) {
        changeLogHtml.value = response.code === 0
          ? options.renderLog(response.data ?? '')
          : '<p>加载失败。</p>'
      }
    } catch (error) {
      if (!isCurrent()) return
      changeLogHtml.value = '<p>加载失败。</p>'
      options.onLogError?.(error)
    }
  }

  return { available, versions, targetVersion, loading, failed, changeLogHtml, installTarget,
    invalidate, refreshVersions, refreshLog }
}

export function confirmedYuzuInstallTarget(
  target: { branch: string; version: string } | null,
  savedBranch: string,
  confirmed: boolean,
) {
  return confirmed && target?.branch === savedBranch ? target : null
}
