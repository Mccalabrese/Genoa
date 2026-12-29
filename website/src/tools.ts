import { existsSync } from 'node:fs';
import { resolve } from 'node:path';
import { inventory } from './inventory.mjs';
import {
  Battery, ChartLine, ClipboardList, CloudSun, Columns3, Download, Image, Keyboard,
  Lock, Moon, Package, PanelRight, PanelsTopLeft, Plane, Radio, RefreshCw, SearchCheck,
  Settings, Shield, Smile, SquareTerminal,
} from '@lucide/astro';

// Only editorial details live here. Directories, package names and targets come from the checkout.
type Details = [title: string, icon: typeof Battery, summary: string, screenshot?: string];
const details: Record<string, Details> = {
  'genoa-settings': ['Settings', Settings, 'Configure idle timers, startup apps, wallpapers, and optional packages. Niri and Sway have separate profiles.'],
  sidebar: ['Sidebar', PanelRight, 'Open quick controls, calendar appointments, media playback, weather, and a market watchlist in one GTK panel.', 'sidebar.png'],
  'genoa-lock': ['Screen lock', Lock, 'Lock the Wayland session, authenticate with PAM, and wait for the lock before suspending.'],
  'wallpaper-manager': ['Wallpapers', Image, 'Index wallpapers in the background and apply the selection you make in Genoa Settings.'],
  'idle-manager': ['Idle services', Moon, 'These systemd user units start the idle manager for each compositor. The genoa-idle executable lives in the Settings crate.'],
  'clip-manager': ['Clipboard', ClipboardList, 'Search and reuse copied items. Managed Niri and Sway sessions keep a local history of text and images.', 'clipboard.png'],
  'kb-launcher': ['Key hints', Keyboard, 'Select a keyboard shortcut sheet in Rofi and read it in a floating terminal.', 'keyhints.png'],
  'emoji-picker': ['Emoji picker', Smile, 'Find an emoji and copy it to the clipboard.', 'emoji.png'],
  'radio-menu': ['Radio', Radio, 'Search Radio Browser for stations, save favorites and play station streams through mpv.', 'rofi-radio.png'],
  'waybar-finance': ['Finance', ChartLine, 'Track Yahoo Finance quotes in the sidebar or open a terminal watchlist with price history.', 'waybar-finance-tui.png'],
  'waybar-weather': ['Weather', CloudSun, 'Look up a location with Nominatim and send coordinates to Open-Meteo for a forecast. Cached weather can appear on the lock screen.', 'waybar-weather.png'],
  'battery-daemon': ['Battery monitor', Battery, 'Monitor battery levels through UPower and send warnings when the charge runs low.'],
  'cloudflare-toggle': ['DNS switch', Shield, 'Check DNS status and switch between the encrypted proxy and direct Cloudflare DNS.', 'DNS.png'],
  'rfkill-manager': ['Airplane mode', Plane, 'Read and toggle wireless radio blocks with rfkill, then check the resulting state.'],
  'sway-workspace': ['Sway workspace', Columns3, 'Report the focused Sway workspace to status bars and scripts.'],
  'waybar-switcher': ['Waybar switcher', PanelsTopLeft, 'Select the matching Waybar configuration when you start Niri or Sway.'],
  'install-wizard': ['Installer', Download, 'Set up packages, hardware integration, desktop sessions, and the Genoa tools on a working Arch installation.'],
  'package-manager': ['Packages', Package, 'Browse optional software from official repositories. Enable Yay explicitly to include AUR packages.'],
  updater: ['Updater', RefreshCw, 'Update Arch packages and installed Yay packages, check firmware, and apply signed Genoa releases.'],
  'update-check': ['Update checker', SearchCheck, 'Count pending package updates for the desktop without installing them.'],
};

const root = resolve('../sysScripts');
const screenshots = resolve('../screenshots');
const rank = new Map(Object.keys(details).map((id, index) => [id, index]));

export const tools = inventory(root)
  .map(target => {
    const { id } = target;
    const [title, Icon, summary, legacyImage] = details[id] ?? [id, SquareTerminal, target.description];
    // Some tools are photographed under their executable name (e.g. genoa-packages).
    const candidates = [`${id}.png`, legacyImage, ...target.files.map(file => `${file}.png`)];
    const image = candidates.find(file => file && existsSync(resolve(screenshots, file)));
    return { ...target, title, Icon, summary, image };
  })
  .sort((a, b) => (rank.get(a.id) ?? rank.size) - (rank.get(b.id) ?? rank.size));
