import { describe, expect, test } from 'bun:test'
import { ref } from 'vue'
import { confirmedYuzuInstallTarget, useEmulatorReleases } from '../src/utils/emulatorReleases'
import type { ApiResponse } from '../src/utils/tauri'

function deferred<T>() {
  let resolve!: (value: ApiResponse<T>) => void
  let reject!: (error: unknown) => void
  const promise = new Promise<ApiResponse<T>>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

function createReleases() {
  const branch = ref('eden')
  const errors: unknown[] = []
  const versions: Array<ReturnType<typeof deferred<string[]>> & { branch: string; isCurrent: () => boolean }> = []
  const logs: Array<ReturnType<typeof deferred<string>> & { branch: string }> = []
  const releases = useEmulatorReleases({
    branch,
    isAvailable: value => value !== 'mainline',
    loadVersions(value, isCurrent) {
      const request = deferred<string[]>()
      versions.push({ ...request, branch: value, isCurrent })
      return request.promise
    },
    loadLog(value) {
      const request = deferred<string>()
      logs.push({ ...request, branch: value })
      return request.promise
    },
    renderLog: text => `<p>${text}</p>`,
    onVersionError: error => errors.push(error),
    onLogError: error => errors.push(error),
  })
  function select(value: string) {
    branch.value = value
    releases.invalidate()
    return releases.refreshVersions()
  }
  return { ...releases, versionsRequests: versions, logs, errors, select }
}

describe('branch and version selection', () => {
  test('A → B → A ignores older responses and leaves loading with the latest request', async () => {
    const release = createReleases()
    const first = release.select('eden')
    const second = release.select('citron-stable')
    const third = release.select('eden')
    const [a, b, current] = release.versionsRequests
    expect(a.isCurrent()).toBe(false)
    expect(b.isCurrent()).toBe(false)
    b.reject('stale error')
    await second
    expect(release.loading.value).toBe(true)
    expect(release.installTarget.value).toBeNull()
    current.resolve({ code: 0, data: ['new', 'older'] })
    await third
    a.resolve({ code: 0, data: ['stale'] })
    await first
    expect(release.errors).toEqual([])
    expect(release.versions.value).toEqual(['new', 'older'])
    expect(release.installTarget.value).toEqual({ branch: 'eden', version: 'new' })
  })

  test('closed branches and directory changes invalidate pending version and changelog results', async () => {
    const release = createReleases()
    const list = release.refreshVersions()
    const log = release.refreshLog()
    await release.select('mainline')
    await release.refreshLog()
    expect(release.versionsRequests).toHaveLength(1)
    expect(release.logs).toHaveLength(1)
    release.versionsRequests[0].resolve({ code: 0, data: ['stale'] })
    release.logs[0].reject('stale log')
    await Promise.all([list, log])
    expect(release.errors).toEqual([])
    expect(release.targetVersion.value).toBe('项目已被关闭')
    expect(release.loading.value).toBe(false)
    expect(release.installTarget.value).toBeNull()

    const reopened = release.select('eden')
    const oldDirectory = release.refreshLog()
    release.invalidate()
    const newDirectory = release.refreshLog()
    release.logs[2].resolve({ code: 0, data: 'current log' })
    release.logs[1].resolve({ code: 0, data: 'stale log' })
    release.versionsRequests[1].resolve({ code: 0, data: ['stale'] })
    await Promise.all([reopened, oldDirectory, newDirectory])
    expect(release.changeLogHtml.value).toBe('<p>current log</p>')
    expect(release.installTarget.value).toBeNull()
  })

  test('installation uses the version with its branch and Yuzu requires confirmed persistence', async () => {
    const release = createReleases()
    const list = release.select('citron-nightly')
    release.versionsRequests[0].resolve({ code: 0, data: [] })
    await list
    expect(release.installTarget.value).toBeNull()
    release.targetVersion.value = 'manual-sha'
    const target = release.installTarget.value
    expect(target).toEqual({ branch: 'citron-nightly', version: 'manual-sha' })
    expect(confirmedYuzuInstallTarget(target, 'citron-nightly', false)).toBeNull()
    expect(confirmedYuzuInstallTarget(target, 'eden', true)).toBeNull()
    expect(confirmedYuzuInstallTarget(target, 'citron-nightly', true)).toEqual(target)
  })

  test('current failures show the existing error state and still allow manual versions', async () => {
    const release = createReleases()
    const list = release.refreshVersions()
    release.versionsRequests[0].reject('current error')
    await list
    expect(release.errors).toEqual(['current error'])
    expect(release.targetVersion.value).toBe('加载失败')
    expect(release.loading.value).toBe(false)
    expect(release.installTarget.value).toBeNull()
    release.targetVersion.value = 'explicit-version'
    expect(release.installTarget.value).toEqual({ branch: 'eden', version: 'explicit-version' })
  })
})
