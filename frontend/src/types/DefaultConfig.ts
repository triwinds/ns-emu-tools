import type {AppConfig} from "@/types";
import { graphicsAdvanced } from '@/utils/graphicsAdvanced'

// 注意：这些是示例默认值，实际路径会根据运行平台自动设置
// Windows: D:\Yuzu, D:\Ryujinx
// macOS: /Applications
// Linux: ~/Yuzu, ~/Ryujinx
export const defaultConfig: AppConfig = {
  "yuzu": {
    "yuzu_path": "D:\\Yuzu",
    "yuzu_version": "",
    "yuzu_firmware": "",
    "branch": "eden"
  },
  "ryujinx": {
    "path": "D:\\Ryujinx",
    "version": "",
    "firmware": "",
    "branch": "ava"
  },
  "ns2": {
    "lichii_parent": null,
    "eglantine_parent": null
  },
  "setting": {
    "ui": {
      "lastOpenEmuPage": "",
      "dark": true,
      "width": 1300,
      "height": 850
    },
    "network": {
      "githubApiMode": "direct",
      "githubDownloadMirror": "cloudflare_load_balance",
      "ryujinxOfficialDownloadMirror": "direct",
      "edenGitDownloadMirror": "auto-detect",
      "useDoh": true,
      "proxy": "system"
    },
    "download": {
      "autoDeleteAfterInstall": true,
      "disableAria2Ipv6": true,
      "removeOldAria2LogFile": true,
      "backend": "auto"
    },
    "other": {
      "rename_yuzu_to_cemu": false,
      "streamline_nvof": true,
      "streamline_sr": false,
      "streamline_fg": true,
      "streamline_nr": false,
      "streamline_nr_intensity": 100,
      "streamline_nr_consolidated": false,
      "streamline_input_scale": 100,
      "streamline_input_max_edge": 0,
      "streamline_sr_mode": "balanced",
      "streamline_sr_preset": "j",
      "streamline_advanced": graphicsAdvanced(),
      "streamline_nr_presets": []
    }
  }
}
