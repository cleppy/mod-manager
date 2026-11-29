# Mod Manager

A lightweight desktop game mod manager for Windows and Linux to install, toggle, order, and launch mods from one place.

## Installation

### Windows
1. Download `mod-manager_0.1.3_x64-setup.exe` (or `mod-manager_0.1.3_x64_en-US.msi`) from [**Releases**](https://github.com/cleppy/mod-manager/releases).
2. Run the installer and launch **Mod Manager**.

### Linux (x86_64)

#### Option A: Ubuntu / Debian (`.deb` — installs WebKitGTK automatically)
```bash
sudo apt install ./mod-manager_0.1.3_amd64.deb
mod-manager
```

#### Option B: Portable Archive (`.tar.gz`)
1. Install the **WebKitGTK 4.1** runtime for your distribution first:
   - **Ubuntu / Debian**: `sudo apt install libwebkit2gtk-4.1-0`
   - **Arch / CachyOS / EndeavourOS**: `sudo pacman -S webkit2gtk-4.1`
   - **Fedora**: `sudo dnf install webkit2gtk4.1`
   - **openSUSE**: `sudo zypper install libwebkit2gtk-4_1-0`
2. Extract and run:
   ```bash
   tar -xzf mod-manager-linux-x86_64.tar.gz
   ./mod-manager
   ```

## How to Use

1. **Select Your Game Folder**: Click **Auto find** to detect your Steam installation automatically, or click **Folder** to select the game directory manually. Use **+ Add game** in the left sidebar to add another built-in or custom game.
2. **Connect Nexus Mods (Optional)**: Save your personal API key under **Settings → Nexus Mods Account** to handle one-click **Mod Manager Download** (`nxm://`) links directly from Nexus Mods.
3. **Install Mods**:
   - Mods downloaded via Nexus or placed into your `Downloads` folder (`.zip`, `.7z`, `.pak`, or `.vpk`) appear automatically in **Incoming** on the right — click **Install**.
   - Use **Export Pack ZIP** / **Import Pack ZIP** to share or install mod packs in one click.
4. **Enable & Play**: Toggle mods on or off with each row's switch *(for Darktide, click `Enable patch` and arrange your load order; for Deadlock, click `Patch gameinfo.gi` and arrange VPK priority)*, then click **Play** to launch the game through Steam.
