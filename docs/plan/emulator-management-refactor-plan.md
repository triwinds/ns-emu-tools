# 模拟器管理重构方案

以 `480969c` 的代码为行为基线，覆盖 `/yuzu` 和 `/ryujinx` 两页的分支选择、版本查询、安装、检测、启动、目录历史和固件入口。本轮实施范围包括等价拆分，以及已确认的安装保护、分支和目录一致性、详情查询去重、Windows 历史恢复和固件默认版本修复。下文的行为基线记录改动前的代码，修复后的预期以实施批次和验收条件为准。

## 现有调用关系

```text
/yuzu、/ryujinx → utils/tauri.ts → main.rs 注册的 Tauri 命令
                                  ├─ 发布仓库 → network → Forgejo / GitHub
                                  ├─ 家族服务 → downloader / archive / platform / firmware
                                  └─ 家族服务 → CONFIG / STORAGE → config.json / storage.json

命令与服务 → installation-event → App.vue → ProgressStore → ProgressDialog
安装前检查 → emulator-running → EmulatorRunningDialog → 本次请求的响应事件
```

页面同时管理 `selectedBranch`、已保存分支、目标版本、历史路径和安装状态。命令层负责 Tauri 参数、对话框和进度收尾，但 Ryujinx 版本检测还在命令中单独查找可执行文件。后端两个家族服务又各自包含安装、检测、用户目录解析、路径持久化和固件编排。重复最集中的位置是手写 `ProgressStep`、路径切换中的读写步骤和两个页面的同形模板。发布规则、文件清理范围及分支状态的含义各有差异。

代码入口见 [Yuzu 页面](../../frontend/src/pages/yuzu.vue)、[Ryujinx 页面](../../frontend/src/pages/ryujinx.vue)、[Tauri 命令注册](../../src-tauri/src/main.rs#L234)、[公共进度构造器](../../src-tauri/src/services/installer.rs)和[前端全局事件监听](../../frontend/src/App.vue#L127)。

## 行为基线

### 分支、发布和页面状态

| 环节 | Yuzu 系 | Ryujinx 系 |
| --- | --- | --- |
| 分支选择 | `eden`、`eden-nightly`、`citron-stable`、`citron-nightly` 可查询发布。`mainline` 和 `ea` 显示项目关闭，仍可管理已有安装。旧值 `citron` 按 `citron-stable` 使用。选择分支立即写入配置，保留原版本和固件字段。列表和日志取页面选中分支，安装传入配置中的分支。 | `mainline`、`canary`、`nextendo`。选择分支只重载配置和所选分支列表，安装传页面选中分支，安装成功后服务写入分支。切目录或检测可将页面选择同步回配置。 |
| 版本列表 | Eden 两个渠道各用自己的 Forgejo 源。保留附件与发布正文内允许的 Eden 下载链接合并规则。Citron Stable 使用 GitHub 的 emulator 发布，Nightly 使用 CI 发布，将同一上游短 SHA 的跨平台资产合并后以该 SHA 查询。 | Mainline 和 Canary 各用自己的 Forgejo 源，其他未匹配的分支回退 Mainline 查询。Nextendo 使用 GitHub，过滤草稿、预发布和非三段数字版本，按数字版本降序排列，指定版本接受有无 `v`。 |
| 更新日志 | 取首条发布正文，空列表返回现有提示，查询失败以命令错误返回。关闭分支在页面隐藏日志入口。 | 取首条发布正文，查询失败、空列表和空正文均可返回成功响应中的说明文本。 |
| 请求状态 | 版本列表区分关闭、加载、空列表和失败。请求结果直接回写页面状态。 | 响应只在回写时的选中分支与请求分支相同时生效。列表和安装目标各有自己的加载失败显示，Mainline/Canary 查询失败时 Tauri 封装抑制报错气泡，Nextendo 保留。 |

发布层继续用现有 `ReleaseInfo`。各渠道的标签、顺序和资产顺序由现有解析规则决定，页面用返回的第一项作为默认安装目标。旧的 `yuzu` 仍沿用后端已有标识和用户目录规则。Ryujinx 的快速分支检测可能返回 `ava`，与页面可选渠道及完整版本检测的含义不同。[Yuzu 分支模型](../../src-tauri/src/models/yuzu_branch.rs) · [Yuzu 发布仓库](../../src-tauri/src/repositories/yuzu.rs) · [Ryujinx 发布仓库](../../src-tauri/src/repositories/ryujinx.rs)

### 安装、进度和取消

两套程序安装命令先发初始步骤，Windows 先调用现有 aria2 检查，再按安装目标检查运行进程，请用户关闭后重试或取消。已有运行确认、下载取消、成功和失败各有各的返回及事件序列。检测不到版本时，命令可返回 `code: 0`、`data: null`，同时把进度标记为失败。保留这一组合、缺少程序时报错的分支，以及通知和控制台文案。[运行确认](../../src-tauri/src/commands/mod.rs#L17) · [Yuzu 命令](../../src-tauri/src/commands/yuzu.rs) · [Ryujinx 命令](../../src-tauri/src/commands/ryujinx.rs)

| 环节 | Yuzu 系 | Ryujinx 系 |
| --- | --- | --- |
| 同版本跳过 | 配置中的版本和规范化分支都相同即跳过，发生在安装锁之前。 | 配置版本加快速检测分支做判断，保留 `ldn` 历史条件及 Nextendo 版本前缀等价判断。 |
| 安装前后顺序 | 进入现有安装锁后校验平台、复查目标进程、删除目标分支旧 exe 或 `.app`，然后查发布、下载、解压和安装。发布校验与下载各自调用详情查询。只删除目标家族的程序入口，其他家族程序仍可共用目录。 | 先查询并下载，解压到系统临时目录 `ryujinx-install`，再检查运行进程并清理旧程序。Windows 匹配安装根目录下 `Ryujinx*.exe`，macOS 清理 `Ryujinx.app`，Linux 清理既定可执行文件。损坏包导致解压失败时尝试删除下载包。 |
| 安装包与落盘 | Windows Eden Stable 按源资产顺序匹配现有扩展名和前缀，Eden Nightly 按架构及后缀优先级选择，Citron Windows 优先 `x64-msvc` ZIP，再回退 `x64-clangtron`。解压到目标旁的独立暂存目录，再覆盖复制。macOS 原样沿用 Eden DMG 或 tar.gz、Citron DMG、应用名及 bundle 后处理规则。Linux 的 Citron 明确返回 AppImage 暂不支持，Eden 当前也没有匹配的 Linux 资产选择。 | 维持各平台及架构的后缀规则和首个匹配资产。Windows/Linux 从 `publish` 目录覆盖复制，Linux 尝试设置执行权限，macOS 复制 `.app` 并执行 bundle 后处理。 |
| 收尾 | Windows MSVC 检查失败会显示步骤错误，安装仍可成功。按设定尝试删除下载包，处理 `cemu.exe` 重命名、保存版本及分支，然后尽力写 `.ns-emu-tools-install.json`。 | 安装后清理临时目录、检查运行环境、写版本及分支，再按设定尝试删除下载包。Windows MSVC 检查失败也可继续安装。 |

两套流程都使用现有下载管理器。Yuzu 系按下载 URL 判断 GitHub 镜像，Ryujinx 仅 Nextendo 使用 GitHub 镜像设置，保留下载源文案。进度对照 `fetch_version → download → extract → install → check_env` 的事件顺序和步骤 ID，同时逐字段比较状态、百分比、速度、大小、下载源及错误。例如下载成功事件的 `progress`，Yuzu 构造器使用 `0.0`，Ryujinx 手写步骤是 `100.0`。特别覆盖取消时后续步骤变为 `cancelled`、同版本跳过后的成功收尾、aria2 提前返回和 MSVC 步骤错误后整体成功。[Yuzu 安装服务](../../src-tauri/src/services/yuzu.rs#L1320) · [Ryujinx 安装服务](../../src-tauri/src/services/ryujinx.rs#L256) · [进度协议](../../src-tauri/src/models/progress.rs)

### 本地程序、用户数据和历史

| 环节 | 现有行为 |
| --- | --- |
| 启动和版本检测 | Yuzu 启动与检测复用可执行文件解析。macOS 按偏好分支找 bundle，其他平台保留 `cemu.exe` 优先条件及既定候选顺序。检测按安装记录指纹、二进制内容、macOS bundle 元数据或 Windows 窗口标题回退，成功时写版本，有明确分支才写分支。Ryujinx Windows/Linux 启动解析优先 Ava，macOS 启动解析 bundle 实际入口。版本检测命令的 macOS 前置检查仍使用固定路径。Ryujinx 完整检测在 Windows 读 PE、macOS 读 plist 和二进制、Linux 只更新分支并返回空版本。Windows 有分支但无版本时可只写分支，macOS 对应分支没有写配置。 |
| 更换和删除历史路径 | 两边先创建缺失目录，再按原 `PathBuf` 比较是否同一路径。切换时保存旧配置快照，从历史恢复或构造家族默认配置，写当前配置，再给新路径补历史。保存/删除历史使用 `normalize_path`，恢复查找直接用 `canonicalize()`，Windows 可能出现长路径前缀不同而未命中。删除只移除历史项。Yuzu 页面用 `getStorage()` 的历史键，Ryujinx 用排序、去重且含当前路径的 `loadHistoryPath`。新目录选择的取消行为也有差异，Yuzu 对话框在前端，Ryujinx 由 Tauri 命令弹出，取消会拒绝调用。 |
| 用户数据和固件 | Yuzu 优先本地 `user`，再按平台、分支和既定顺序找用户目录。`qt-config.ini` 可覆盖 NAND 和 load，保留两者的转义解码规则。Yuzu 固件写入 NAND 的 `system/Contents/registered`，密钥在 `keys`。Ryujinx 优先现存 `portable`，再查系统用户目录。固件安装的用户目录入口在无现存目录时尝试创建 `portable`，固件检测的目标解析入口可以返回系统默认路径且无建目录副作用。Ryujinx 固件先解压到 `tmp`，再重组 `bis/system/Contents/registered` 下的 NCA 目录，密钥在 `system`。两边显式指定与配置相同的固件版本会跳过。未指定版本时传入 `latest`，通用服务按字面标签查找，列表没有这个标签时会失败。 |

`config.json` 和 `storage.json` 的文件位置、字段、默认值和既有存储策略属于兼容范围。密钥页、固件检测、Yuzu 存档备份和金手指依赖这些路径。画面增强从当前配置和历史快照枚举候选，保留既有目标发现和启动规则。[应用配置](../../src-tauri/src/config.rs#L199) · [历史持久化](../../src-tauri/src/models/storage.rs#L97) · [固件路径](../../src-tauri/src/services/firmware.rs#L486) · [画面增强候选](../../src-tauri/src/services/graphics_components/mod.rs#L31)

## 等价拆分顺序

1. **先固定重构基线。** 给现有纯函数使用固定发布 JSON、资产清单和二进制元数据样本。对安装和历史切换捕获有序事件、目标目录前后快照、配置/历史写入和返回结果。只为难以复现的网络、进程、写入失败加局部测试入口，生产入口继续调用原有依赖。用隔离配置目录运行涉及全局 `CONFIG`/`STORAGE` 的用例，避免并行用例共用真实配置。
2. **先拆服务文件，再消除重复。** 在 `services/yuzu`、`services/ryujinx` 下按需划分 `install`、`detection`、`paths` 和固件入口，把对外使用的函数通过原模块导出。发布源、列表和详情解析仍在 `repositories`，平台/架构包匹配留在家族安装模块。Ryujinx 版本检测前置路径计算可移到家族服务，继续保留与启动解析不同的 macOS 路径及现有错误信息。移动代码后先验证调用点和平台 `cfg`。
3. **复用已有进度构造器。** 将 Ryujinx 及两边跳过安装的手写步骤逐步改为 `installer.rs` 的构造器。先逐字段确认默认值相同，文案、下载源、`null`/省略字段、事件次序和收尾都通过对照后，再提取命令层共用的程序安装前置检查与结果收尾。固件用自己的进度阶段，复用局限在等价步骤。保留 Tauri 命令名、参数、成功及失败形状，继续使用 `InstallReporter`、`wait_for_emulator_exit` 和现有下载接口。
4. **收拢路径切换。** 在家族服务内先给当前路径、历史查找键、默认配置及写入各起清楚的函数名。两边共用的部分经过回归验证后，可以提取一个选择历史快照或默认配置的局部函数。家族入口继续控制各自的配置字段、存储操作、刷新顺序和错误返回。保留当前的持久化次序与锁范围，目录解析和可能创建目录的调用明确区分。
5. **最后拆前端。** 保留两个路由入口、模板布局、按钮禁用状态和原有 Tauri 调用。先抽只接收数据和发出交互事件的展示组件，例如安装路径行和版本选择区。把目录选择、选中分支与配置同步、安装后的重载、日志、固件警告和上次打开页面的记录留在各页。两边确实等价的状态更新才提取为小型 composable。用可控制返回顺序的请求验证快速切分支、空列表、错误和取消，并对照控制台及通知。

## 业务逻辑优化清单

### 可随等价重构实施

| 位置 | 当前逻辑 | 优化与验收 |
| --- | --- | --- |
| 两页的版本状态 | Yuzu 在 `handleSelectedBranchUpdate` 和 `updateYuzuReleaseVersions` 重复判断关闭分支，调用方 `await` 的外层函数实际返回 `void`。Ryujinx 把接口返回的版本字符串转成只含 `tag_name` 的对象，再从对象中取同一个值。 | Yuzu 将关闭、清空、开始加载收进一个入口，保留现有触发点及异步时序。Ryujinx 直接以字符串数组驱动下拉和默认值。断言关闭分支不发请求，两页均维持首项、空列表和错误显示。[Yuzu 版本状态](../../frontend/src/pages/yuzu.vue#L416) · [Ryujinx 版本状态](../../frontend/src/pages/ryujinx.vue#L343) |
| 发布列表的仓库入口 | Yuzu 命令自行提取 tag，仓库还有一套分支分派及提取逻辑。Ryujinx 服务和仓库各有一套列表转版本号。 | 两套仓库各保留一个以 `ReleaseInfo` 列表投影 `tag_name` 的实现，原有公开函数可继续转发。对同一发布夹具比对分支别名、回退、错误字符串和结果顺序。[Yuzu 发布仓库](../../src-tauri/src/repositories/yuzu.rs#L32) · [Ryujinx 发布仓库](../../src-tauri/src/repositories/ryujinx.rs#L162) |
| 路径切换和程序清单 | 两套服务都对新路径重复 `canonicalize()` 并检查历史。Ryujinx 清理和进程检测各写一次 Windows 文件名匹配。Yuzu 删除目标和检查进程各写一次目标分支到 exe 的映射。 | 先给现有查找键和历史读取各留一个实现，保持保存旧历史、写当前配置、重新检查并补新历史的顺序。复用目标 exe 映射及 Windows 的文件名匹配谓词，保留目录读取和文件类型检查的现有行为。用共目录、历史缺失和保存配置期间历史变化的夹具核对。[Yuzu 路径切换](../../src-tauri/src/services/yuzu.rs#L2389) · [Ryujinx 路径切换](../../src-tauri/src/services/ryujinx.rs#L1401) · [Ryujinx 程序清单](../../src-tauri/src/services/ryujinx.rs#L165) |
| Ryujinx 安装准备 | 当前先扫描已装 exe 的 Nextendo 标记，再检查配置中是否有版本、是否同版本。无论能否跳过都可能整文件读取。Ryujinx 页面还等待 `getPlatform()`，结果只供未使用的 `isMacOS`。 | 先比较配置版本，只有满足同版本且实际需要分支判定时才读取 exe。覆盖无版本、不同版本、Nextendo `v` 前缀、同版本不同分支和 `ldn`。确认页面启动时的平台查询错误提示属于可移除的闲置调用副作用后，移除该查询及状态。[安装跳过判断](../../src-tauri/src/services/ryujinx.rs#L256) · [Ryujinx 页面初始化](../../frontend/src/pages/ryujinx.vue#L330) |
| 固件版本查找 | 通用固件服务为一次版本匹配构造整个 `HashMap`。 | 对明确版本用逆序扫描保留当前同标签最后一条胜出的语义，复用该条记录作为下载参数。覆盖正常、重复和缺失标签。[固件查找](../../src-tauri/src/services/firmware.rs#L121) |

## 已确认的业务改动与实施批次

每批独立验证，等价拆分的提交按现有行为验收，业务修复的提交按本节的新预期验收。先增加能重现问题的用例，再修改对应流程。Tauri 命令及响应格式、两页选择分支时的持久化规则、发布源、资产选择顺序、用户数据布局和进度步骤 ID 延续现有约定。

### 第一批 保护旧安装并固定目标目录

- **一次安装只使用一个目标目录。** 命令开始时确定安装根目录、请求分支、版本和该次操作用到的设置，并将目标传给运行检测、暂存、替换和安装记录写入。安装期间允许配置切到别处。若完成时当前路径已切走，更新实际安装路径的历史快照，当前目录的版本和分支继续使用其自身配置。路径切换和最终写回须协调，覆盖切走后切回和写回失败。
- **先校验新包，再动旧程序。** 两家族都先把新包解压到本次安装的独立暂存目录。Yuzu 检查所选分支和平台对应的程序入口，Ryujinx 检查 `publish` 内支持的可执行文件或可解析的 macOS bundle 入口。包校验完成后，在替换前复查目标进程。针对同一实际目标目录协调替换，Ryujinx 不再共用固定的 `ryujinx-install` 暂存目录。
- **约束替换范围。** 沿用各平台的待清理程序范围和共目录规则，保留用户目录及其他模拟器文件。查询失败、下载失败或取消、解压及结构校验失败时，旧程序和已装版本应可继续使用。替换阶段若涉及文件回滚，在实施时明确哪些文件能在复制或重命名失败后恢复，并用故障注入验证；只有替换完成后才登记新版本。

验收使用临时目录，覆盖共目录、坏压缩包、解压成功但缺少程序、替换前进程重新启动、安装中切目录及同目标并发。对照旧文件、实际安装目录、用户数据、历史记录和当前配置。[Yuzu 安装与配置写入](../../src-tauri/src/services/yuzu.rs#L1320) · [Ryujinx 暂存与替换](../../src-tauri/src/services/ryujinx.rs#L551)

### 第二批 绑定页面的分支与目标版本

- 版本和更新日志请求携带发起时的分支与递增序号。旧请求不能覆盖新列表、日志、错误或加载状态。切到关闭分支、切换安装目录和离开页面时，使相关旧请求失效。
- 安装提交使用同一次版本列表对应的分支和目标版本。Yuzu 仍先保存分支，分支保存失败或列表与已保存分支不符时停用安装。Ryujinx 仍只在安装成功后写入分支。维持两页现有的渠道和提示策略。

验收模拟 A → B → A、旧响应晚到、切到关闭分支、保存配置失败及目录切换。核对最终显示、按钮可用状态和传给 Tauri 的分支及版本。[Yuzu 分支刷新与安装](../../frontend/src/pages/yuzu.vue#L450) · [Ryujinx 版本加载](../../frontend/src/pages/ryujinx.vue#L343)

### 第三批 复用发布详情并修复历史路径和默认固件版本

| 改动 | 目标行为与验收 |
| --- | --- |
| Yuzu 发布详情只查一次 | 令版本校验返回 `ReleaseInfo` 给下载阶段，独立下载入口继续自行查询。单次安装验证仓库详情调用一次，覆盖 Eden Forgejo、Citron Stable 和 Citron Nightly SHA 合并。版本不存在沿用 `fetch_version` 的错误位置，找不到适用包沿用 `download` 的错误位置。镜像、下载源文案和选包顺序按基线验证。[详情校验](../../src-tauri/src/services/yuzu.rs#L598) · [下载详情查询](../../src-tauri/src/services/yuzu.rs#L495) |
| 统一 Windows 历史路径键 | 保存、查找和删除共用目录身份键，保留配置中原始路径值。读取已有 `storage.json` 时兼容旧键，只在确认等价目录后恢复对应快照。测试 Windows 盘符、UNC、长路径前缀、相对路径和历史重复项，确认切回时恢复原版本、分支和固件字段，画面增强仍能枚举历史目标。[历史保存和删除](../../src-tauri/src/models/storage.rs#L97) · [现有路径规范化](../../src-tauri/src/utils/common.rs#L74) |
| 未指定固件版本时选择最新 | `None` 由后端按当前发布列表顺序选择首个可安装版本，返回并保存真实标签。继续精确匹配显式版本，保留显式同版本跳过；空列表沿用获取固件步骤的错误通道。页面刷新时保留仍可用的用户选择，合并同时进行的列表请求。覆盖未选版本、空列表、明确版本、重复标签、快速换页和下载失败。[固件列表状态](../../frontend/src/stores/app.ts#L19) · [固件版本解析](../../src-tauri/src/services/firmware.rs#L143) |

### 另行评估的行为调整

`cemu.exe` 已存在时的覆盖归属、用已安装身份强化同版本跳过，以及统一 Ryujinx 固件安装与检测的用户目录回退，分别涉及已有文件、历史安装兼容和数据路径。等价拆分保留这三处行为；本次安装保护仍检查本次包的实际程序入口并固定操作目录。[Yuzu 启动入口](../../src-tauri/src/services/yuzu.rs#L1510) · [Ryujinx 快速分支检测](../../src-tauri/src/services/ryujinx.rs#L222) · [固件路径](../../src-tauri/src/services/firmware.rs#L486)

## 回归验收

| 场景 | 对照项 |
| --- | --- |
| 分支与发布 | 四个可下载的 Yuzu 渠道、关闭分支、旧 `citron`。Ryujinx 三个渠道及 `ava`、`ldn` 等历史输入。比较选分支后是否写配置、安装实参、版本顺序、资产选择、更新日志空值与失败结果。Yuzu 新流程断言单次详情查询。 |
| 程序安装 | 首次安装、覆盖安装、同版本跳过、进程运行时重试或取消、下载错误与取消、解压或复制失败、暂存目录清理失败、MSVC 检查失败，以及自动删包开关。新流程另外断言校验失败时旧程序仍可用，以及切目录、并发安装时仅实际目标收到安装结果。以文件树夹具验证文件和配置，使用真实包做平台冒烟。 |
| 程序检测与启动 | 安装元数据匹配、指纹变化回退、老安装无记录、找不到 exe、存在但无版本、Nextendo 标记、macOS bundle 入口与 Linux Ryujinx 仅识别分支。断言返回 payload、进度终态、后续配置字段与启动路径。 |
| 目录与固件 | 原路径、切到新路径、切回历史路径、Windows 长路径及 UNC、取消目录选择、删除历史及重启。用临时目录验证便携模式、系统用户目录、自定义 NAND/load、同版本跳过、未指定版本时保存真实固件标签及 Ryujinx 重组路径。回归密钥、存档、金手指和画面增强目标枚举。 |
| 页面与事件 | 用延迟响应覆盖快速切分支，断言只有当前请求能更新版本、日志和按钮状态。验证下载进度、全局进度弹窗、运行确认重试/取消和窗口关闭后的监听生命周期。 |

实施时先运行已有的进度、资产选择、版本检测、配置和存储测试，再补缺少的行为回归。`frontend` 执行 `bun test`、`bun run type-check`，在 Tauri 中检查两个实际页面。Rust 改动依次执行 `cargo fmt`、宿主 `cargo check` 和 Windows 目标 `cargo check --target x86_64-pc-windows-msvc`，清理两次检查的错误和警告。macOS 优先使用原生环境验证 bundle 安装和检测，从 Windows 验证编译使用 `cargo zigbuild`。Linux 验证当前实际支持的 Ryujinx 安装和检测，以及 Yuzu 系不支持的平台路径。真实下载复用现有按需运行的 Eden、Eden Nightly、Citron 集成用例，Ryujinx 用隔离目录检查三个渠道。每批提交先通过对应回归，再开始下一批。[进度 Store 测试](../../frontend/tests/progressStore.test.ts) · [Eden Nightly 集成测试](../../src-tauri/tests/eden_nightly_e2e.rs) · [Citron 集成测试](../../src-tauri/tests/citron_branch_e2e.rs)
