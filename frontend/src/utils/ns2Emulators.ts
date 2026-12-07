import eglantineIcon from '@/assets/eglantine.webp'
import lichiiIcon from '@/assets/lichii.webp'
import type { Ns2Emulator } from '@/utils/tauri'

export const ns2Emulators = {
  lichii: {
    name: 'Lichii',
    repository: 'zortos293/Lichii',
    // Official dist/branding/lichii_icon.png artwork by YOB (yobslab).
    icon: lichiiIcon,
  },
  eglantine: {
    name: 'Eglantine',
    repository: 'Eglantine-Community/Eglantine',
    // Official dist/Eglantine.png artwork.
    icon: eglantineIcon,
  },
} satisfies Record<Ns2Emulator, { name: string; repository: string; icon: string }>
