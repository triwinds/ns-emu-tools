/**
 * Tauri API 封装层
 *
 * 提供统一的 API 调用接口，封装 Tauri invoke 和事件监听
 */

import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn, type EventCallback } from '@tauri-apps/api/event'

// ============ 类型定义 ============

/** API 响应格式 */
export interface ApiResponse<T> {
  code: number
  data?: T
  msg?: string
}

/** 下载进度 */
export interface DownloadProgress {
  downloaded: number
  total: number
  speed: number
  percentage: number
  eta?: number
}

/** 安装进度 */
export interface InstallProgress {
  stage: string
  step: number
  total_steps: number
  message?: string
  download?: DownloadProgress
}

/** 消息类型 */
export type MessageType = 'info' | 'success' | 'warning' | 'error'

/** 通知消息 */
export interface NotifyMessage {
  type: MessageType
  content: string
  persistent: boolean
}

export interface GithubMirrorFallbackNotice {
  previous_mirror: string
  effective_mirror: string
  message: string
}

export interface GithubMirrorListResponse {
  mirrors: Array<[string, string, string]>
  fallback_notice?: GithubMirrorFallbackNotice
}

export interface AppNoticeMessage {
  type: MessageType
  content: string
  persistent?: boolean
}

/** Rust 后端序列化的错误结构（见 src-tauri/src/error.rs 的 ErrorResponse） */
export interface ErrorResponse {
  code: number
  message: string
  details?: string | null
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null
}

function tryParseJson(text: string): unknown {
  try {
    return JSON.parse(text)
  } catch {
    return undefined
  }
}

export function extractErrorMessage(error: unknown): string {
  // 1) 直接字符串
  if (typeof error === 'string') return error

  // 2) 形如 { code, message, details }
  if (isRecord(error) && typeof error.code === 'number' && typeof error.message === 'string') {
    const details = typeof error.details === 'string' ? `\n${error.details}` : ''
    return `${error.message}${details}`
  }

  // 3) JS Error / InvokeError: 优先 message
  if (isRecord(error) && typeof error.message === 'string') {
    const msg = error.message
    const maybeJson = msg.trim().startsWith('{') ? tryParseJson(msg) : undefined
    if (
      isRecord(maybeJson) &&
      typeof maybeJson.code === 'number' &&
      typeof maybeJson.message === 'string'
    ) {
      const details = typeof maybeJson.details === 'string' ? `\n${maybeJson.details}` : ''
      return `${maybeJson.message}${details}`
    }
    return msg
  }

  // 4) 兜底
  try {
    return String(error)
  } catch {
    return 'Unknown error'
  }
}

function showGlobalError(cmd: string, error: unknown, notifyOnError: boolean) {
  const msg = extractErrorMessage(error)
  const line = `[ERROR] ${cmd}: ${msg}`

  // 统一记录到控制台，按需通过应用级 snackbar 提示用户。
  try {
    ;(window as any)?.$bus?.emit?.('APPEND_CONSOLE_MESSAGE', line)
    if (notifyOnError) {
      ;(window as any)?.$bus?.emit?.('showNotifyMessage', {
        type: 'error',
        content: msg || '操作失败',
        persistent: true,
      })
    }
  } catch {
    // ignore
  }
}

/** 更新检查结果 */
export interface UpdateCheckResult {
  hasUpdate: boolean
  currentVersion: string
  latestVersion: string
  description: string
  downloadUrl?: string
  htmlUrl?: string
}

/** 固件信息 */
export interface FirmwareInfo {
  name: string
  version: string
  url: string
  filename: string
  size: string
  md5?: string
}

// ============ 事件名称常量 ============

export const Events = {
  INSTALL_PROGRESS: 'install-progress',
  DOWNLOAD_PROGRESS: 'download-progress',
  NOTIFY_MESSAGE: 'notify-message',
  LOG_MESSAGE: 'log-message',
} as const

// ============ Tauri 命令调用封装 ============

/**
 * 调用 Tauri 命令
 * @param cmd 命令名称
 * @param args 命令参数
 * @param options 错误提示选项，默认显示报错气泡
 * @returns Promise<T>
 */
export async function invokeCommand<T>(
  cmd: string,
  args?: Record<string, unknown>,
  options: { notifyOnError?: boolean; isCurrent?: () => boolean } = {},
): Promise<T> {
  try {
    return await invoke<T>(cmd, args)
  } catch (error) {
    if (options.isCurrent?.() !== false) {
      console.error(`Tauri command error [${cmd}]:`, error)
      showGlobalError(cmd, error, options.notifyOnError !== false)
    }
    throw error
  }
}

// ============ 通用 API ============

/** 获取配置 */
export async function getConfig() {
  return invokeCommand<Config>('get_config')
}

/** 保存配置 */
export async function saveConfig(config: Config) {
  return invokeCommand<void>('save_config', { config })
}

/** 获取存储数据 */
export async function getStorage() {
  return invokeCommand<Storage>('get_storage')
}

/** 获取应用版本 */
export async function getAppVersion() {
  return invokeCommand<string>('get_app_version')
}

/** 获取当前运行平台 */
export async function getPlatform() {
  return invokeCommand<string>('get_platform')
}

/** 打开文件夹 */
export async function openFolder(path: string) {
  return invokeCommand<void>('open_folder', { path })
}

/** 打开 config.json 所在文件夹 */
export async function openConfigFolder() {
  return invokeCommand<void>('open_config_folder')
}

/** 打开 URL */
export async function openUrl(url: string) {
  return invokeCommand<void>('open_url', { url })
}

/** 更新设置 */
export async function updateSetting(setting: CommonSetting) {
  return invokeCommand<void>('update_setting', { setting })
}

/** 更新上次打开的模拟器页面 */
export async function updateLastOpenEmuPage(page: string) {
  return invokeCommand<void>('update_last_open_emu_page', { page })
}

/** 更新深色模式状态 */
export async function updateDarkState(dark: boolean) {
  return invokeCommand<void>('update_dark_state', { dark })
}

/** 检查应用更新 */
export async function checkUpdate(includePrerelease: boolean = false) {
  return invokeCommand<UpdateCheckResult>('check_update', { includePrerelease })
}

/** 加载变更日志 */
export async function loadChangeLog() {
  return invokeCommand<string>('load_change_log')
}

/** 下载应用更新 */
export async function downloadAppUpdate(includePrerelease: boolean = false, downloadUrl?: string) {
  return invokeCommand<string>('download_app_update', { includePrerelease, downloadUrl })
}

/** 安装应用更新 */
export async function installAppUpdate(updateFile: string) {
  return invokeCommand<void>('install_app_update', { updateFile })
}

/** 根据 tag 更新自身（一体化更新流程） */
export async function updateSelfByTag(tag: string) {
  return invokeCommand<void>('update_self_by_tag', { tag })
}

/** 获取 GitHub 镜像列表 */
export async function getGithubMirrors() {
  return invokeCommand<GithubMirrorListResponse>('get_github_mirrors')
}

/** 强制刷新 GitHub 镜像列表 */
export async function refreshGithubMirrors() {
  return invokeCommand<GithubMirrorListResponse>('refresh_github_mirrors')
}

/** 获取待展示的 GitHub 镜像失效通知 */
export async function takePendingGithubMirrorFallbackNotice() {
  return invokeCommand<GithubMirrorFallbackNotice | null>('take_pending_github_mirror_fallback_notice')
}

/** 获取游戏数据映射 */
export async function getGameData() {
  return invokeCommand<Record<string, any>>('get_game_data')
}

/** 获取可用固件信息列表 */
export async function getAvailableFirmwareInfos() {
  return invokeCommand<FirmwareInfo[]>('get_available_firmware_infos')
}

/** 加载历史路径列表 */
export async function loadHistoryPath(emuType: string) {
  return invokeCommand<string[]>('load_history_path', { emuType })
}

/** 检测固件版本 */
export async function detectFirmwareVersion(emuType: string) {
  return invokeCommand<string>('detect_firmware_version', { emuType })
}

// ============ 事件监听封装 ============

/**
 * 监听安装进度事件
 */
export async function onInstallProgress(
  callback: EventCallback<InstallProgress>
): Promise<UnlistenFn> {
  return listen<InstallProgress>(Events.INSTALL_PROGRESS, callback)
}

/**
 * 监听下载进度事件
 */
export async function onDownloadProgress(
  callback: EventCallback<DownloadProgress>
): Promise<UnlistenFn> {
  return listen<DownloadProgress>(Events.DOWNLOAD_PROGRESS, callback)
}

/**
 * 监听消息通知事件
 */
export async function onNotifyMessage(
  callback: EventCallback<NotifyMessage>
): Promise<UnlistenFn> {
  return listen<NotifyMessage>(Events.NOTIFY_MESSAGE, callback)
}

/**
 * 监听日志消息事件
 */
export async function onLogMessage(callback: EventCallback<string>): Promise<UnlistenFn> {
  return listen<string>(Events.LOG_MESSAGE, callback)
}

// ============ 配置类型定义 ============

/** Yuzu 配置 */
export interface YuzuConfig {
  yuzu_path: string
  yuzu_version?: string
  yuzu_firmware?: string
  branch: string
}

/** Ryujinx 配置 */
export interface RyujinxConfig {
  path: string
  version?: string
  firmware?: string
  branch: string
}

export interface Ns2Config {
  lichii_parent: string | null
  eglantine_parent: string | null
}

/** 网络设置 */
export interface NetworkSetting {
  githubApiMode: string
  githubDownloadMirror: string
  ryujinxOfficialDownloadMirror: string
  edenGitDownloadMirror: string
  useDoh: boolean
  proxy: string
}

/** 下载设置 */
export interface DownloadSetting {
  autoDeleteAfterInstall: boolean
  disableAria2Ipv6: boolean
  removeOldAria2LogFile: boolean
}

/** UI 设置 */
export interface UiSetting {
  lastOpenEmuPage: string
  dark: boolean
  width: number
  height: number
}

/** 其他设置 */
export interface OtherSetting {
  rename_yuzu_to_cemu: boolean
  streamline_nvof: boolean
  streamline_fg?: boolean
  streamline_nr?: boolean
  streamline_nr_intensity?: number
  streamline_nr_consolidated?: boolean
  streamline_input_scale?: number
  streamline_input_max_edge?: number
  streamline_advanced?: import('./graphicsAdvanced').GraphicsAdvanced
  streamline_nr_presets?: import('./nrPresets').NrPreset[]
  streamline_sr: boolean
  streamline_sr_mode: 'quality' | 'balanced' | 'performance' | 'dlaa'
}

/** 通用设置 */
export interface CommonSetting {
  ui: UiSetting
  network: NetworkSetting
  download: DownloadSetting
  other: OtherSetting
}

/** 应用配置 */
export interface Config {
  yuzu: YuzuConfig
  ryujinx: RyujinxConfig
  ns2: Ns2Config
  setting: CommonSetting
}

/** 存储数据 */
export interface Storage {
  yuzu_history: Record<string, YuzuConfig>
  ryujinx_history: Record<string, RyujinxConfig>
  yuzu_save_backup_path: string
}

export type Ns2Emulator = 'lichii' | 'eglantine'

export interface Ns2Status {
  path: string
  installed: boolean
  installedVersion: string | null
  platformSupported: boolean
}

export function getNs2Status(emulator: Ns2Emulator) {
  return invokeCommand<Ns2Status>('get_ns2_status', { emulator })
}

export function updateNs2InstallParent(emulator: Ns2Emulator, parent: string) {
  return invokeCommand<Ns2Status>('update_ns2_install_parent', { emulator, parent })
}

export function getNs2Versions(emulator: Ns2Emulator) {
  return invokeCommand<string[]>('get_ns2_versions', { emulator }, { notifyOnError: false })
}

export function getNs2Changelog(emulator: Ns2Emulator, version: string) {
  return invokeCommand<string>('get_ns2_changelog', { emulator, version }, { notifyOnError: false })
}

export function installNs2Version(emulator: Ns2Emulator, version: string) {
  return invokeCommand<void>('install_ns2_version', { emulator, version })
}

export function startNs2(emulator: Ns2Emulator) {
  return invokeCommand<void>('start_ns2', { emulator })
}

// ============ Yuzu API ============

/** 获取所有 Yuzu 版本 */
export async function getAllYuzuVersions(branch: string, isCurrent?: () => boolean) {
  return invokeCommand<ApiResponse<string[]>>('get_all_yuzu_versions', { branch }, { isCurrent })
}

/** 安装 Yuzu */
export async function installYuzu(targetVersion: string, branch: string) {
  return invokeCommand<ApiResponse<void>>('install_yuzu_by_version', {
    targetVersion,
    branch
  })
}

/** 检测 Yuzu 版本 */
export async function detectYuzuVersion() {
  return invokeCommand<ApiResponse<string | null>>('detect_yuzu_version_command')
}

/** 启动 Yuzu */
export async function startYuzu() {
  return invokeCommand<ApiResponse<void>>('start_yuzu_command')
}

/** 获取 Yuzu 可执行文件路径 */
export async function getYuzuExePath() {
  return invokeCommand<ApiResponse<string>>('get_yuzu_exe_path_command')
}

/** 打开 Yuzu keys 文件夹 */
export async function openYuzuKeysFolder() {
  return invokeCommand<ApiResponse<void>>('open_yuzu_keys_folder_command')
}

/** 打开 Ryujinx keys 文件夹 */
export async function openRyujinxKeysFolder() {
  return invokeCommand<ApiResponse<void>>('open_ryujinx_keys_folder_command')
}

/** 获取 Yuzu 用户数据路径 */
export async function getYuzuUserPath() {
  return invokeCommand<ApiResponse<string>>('get_yuzu_user_path_command')
}

/** 获取 Yuzu NAND 路径 */
export async function getYuzuNandPath() {
  return invokeCommand<ApiResponse<string>>('get_yuzu_nand_path_command')
}

/** 获取 Yuzu load 路径 */
export async function getYuzuLoadPath() {
  return invokeCommand<ApiResponse<string>>('get_yuzu_load_path_command')
}

/** 更新 Yuzu 路径 */
export async function updateYuzuPath(newPath: string) {
  return invokeCommand<ApiResponse<void>>('update_yuzu_path_command', { newPath })
}

/** 获取 Yuzu 变更日志 */
export async function getYuzuChangeLogs(branch?: string, isCurrent?: () => boolean) {
  return invokeCommand<ApiResponse<string>>('get_yuzu_change_logs_command', { branch }, { isCurrent })
}

/** 安装固件到 Yuzu */
export async function installFirmwareToYuzu(firmwareVersion: string | null) {
  return invokeCommand<ApiResponse<void>>('install_firmware_to_yuzu_command', {
    firmwareVersion
  })
}

/** 切换 Yuzu 分支 */
export async function switchYuzuBranch(branch: string, isCurrent?: () => boolean) {
  return invokeCommand<ApiResponse<void>>('switch_yuzu_branch', { branch }, { isCurrent })
}

/** 取消下载（统一接口） */
export async function cancelDownload(removeFiles?: boolean) {
  return invokeCommand<ApiResponse<string | null>>('cancel_download_command', { removeFiles })
}

/** 删除历史路径 */
export async function deleteHistoryPath(emuType: string, path: string) {
  return invokeCommand<ApiResponse<void>>('delete_history_path', { emuType, path })
}

// ============ Ryujinx API ============

/** 获取所有 Ryujinx 版本 */
export async function getAllRyujinxVersions(branch: string, isCurrent?: () => boolean) {
  // 原版 Mainline / Canary 服务已下线，查询失败时保留日志，不显示报错气泡。
  return invokeCommand<ApiResponse<string[]>>(
    'get_all_ryujinx_versions_command',
    { branch },
    { notifyOnError: branch === 'nextendo', isCurrent },
  )
}

/** 安装 Ryujinx */
export async function installRyujinx(targetVersion: string, branch: string) {
  return invokeCommand<ApiResponse<void>>('install_ryujinx_by_version_command', {
    targetVersion,
    branch
  })
}

/** 启动 Ryujinx */
export async function startRyujinx() {
  return invokeCommand<ApiResponse<void>>('start_ryujinx_command')
}

/** 更新 Ryujinx 路径 */
export async function updateRyujinxPath(newPath: string) {
  return invokeCommand<ApiResponse<void>>('update_ryujinx_path_command', { newPath })
}

/** 选择并更新 Ryujinx 路径 */
export async function askAndUpdateRyujinxPath() {
  return invokeCommand<ApiResponse<string>>('ask_and_update_ryujinx_path_command')
}

/** 检测 Ryujinx 版本 */
export async function detectRyujinxVersion() {
  return invokeCommand<ApiResponse<string | null>>('detect_ryujinx_version_command')
}

/** 检测 Ryujinx 分支 */
export async function detectRyujinxBranch() {
  return invokeCommand<ApiResponse<string>>('detect_ryujinx_branch_command')
}

/** 获取 Ryujinx 变更日志 */
export async function getRyujinxChangeLogs(branch: string, isCurrent?: () => boolean) {
  return invokeCommand<ApiResponse<string>>('get_ryujinx_change_logs_command', { branch }, { isCurrent })
}

/** 安装固件到 Ryujinx */
export async function installFirmwareToRyujinx(firmwareVersion: string | null) {
  return invokeCommand<ApiResponse<void>>('install_firmware_to_ryujinx_command', {
    firmwareVersion
  })
}

/** 删除路径（文件或文件夹） */
export async function deletePath(path: string) {
  return invokeCommand<void>('delete_path', { path })
}

// ============ 工具函数 ============

/**
 * 检查是否在 Tauri 环境中运行
 */
export function isTauri(): boolean {
  return '__TAURI_INTERNALS__' in window
}

/**
 * 格式化文件大小
 */
export function formatSize(bytes: number): string {
  const KB = 1024
  const MB = KB * 1024
  const GB = MB * 1024

  if (bytes >= GB) {
    return `${(bytes / GB).toFixed(2)} GB`
  } else if (bytes >= MB) {
    return `${(bytes / MB).toFixed(2)} MB`
  } else if (bytes >= KB) {
    return `${(bytes / KB).toFixed(2)} KB`
  } else {
    return `${bytes} B`
  }
}

/**
 * 格式化速度
 */
export function formatSpeed(bytesPerSec: number): string {
  return `${formatSize(bytesPerSec)}/s`
}

/**
 * 格式化持续时间
 */
export function formatDuration(seconds: number): string {
  if (seconds >= 3600) {
    const hours = Math.floor(seconds / 3600)
    const minutes = Math.floor((seconds % 3600) / 60)
    return `${hours}h ${minutes}m`
  } else if (seconds >= 60) {
    const minutes = Math.floor(seconds / 60)
    const secs = seconds % 60
    return `${minutes}m ${secs}s`
  } else {
    return `${seconds}s`
  }
}
