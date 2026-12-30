<p align="center"><img src="assets/pairova.svg" width="96" alt=""></p>
<h1 align="center">Pairova</h1>
<p align="center">Send files, share the clipboard and see phone notifications between Windows, Linux and Android, over your own network.</p>
<p align="center">
  <a href="https://xdsorite.github.io/pairova/"><b>Website and downloads</b></a> &nbsp;|&nbsp;
  <a href="https://github.com/XDSORITE/pairova/releases">All releases</a> &nbsp;|&nbsp;
  <a href="https://github.com/XDSORITE/pairova/issues">Report a problem</a>
</p>

![The Pairova window, connected to a phone](site/static/window.png)

Pairova links your computers and phone directly. There is no account and no server, and every connection is encrypted. The only thing it ever gets from the internet is a video decoder, on Linux and on Windows versions without one, and it asks first (see [Privacy](#privacy)).

## Download

This is version 0.1.1, a pre-release. The main features work, and some still need testing on more hardware (see [What is tested](#what-is-tested)).

| System | Download |
| --- | --- |
| Windows 10 and 11 | [Installer](https://github.com/XDSORITE/pairova/releases/download/v0.1.1/pairova-0.1.1-windows-x64-setup.exe) or [portable zip](https://github.com/XDSORITE/pairova/releases/download/v0.1.1/pairova-0.1.1-windows-x64.zip) |
| Windows on ARM | [Installer](https://github.com/XDSORITE/pairova/releases/download/v0.1.1/pairova-0.1.1-windows-arm64-setup.exe) or [portable zip](https://github.com/XDSORITE/pairova/releases/download/v0.1.1/pairova-0.1.1-windows-arm64.zip) |
| Ubuntu, Debian, Mint, Pop!_OS | [.deb](https://github.com/XDSORITE/pairova/releases/download/v0.1.1/pairova-0.1.1-linux-amd64.deb) ([ARM](https://github.com/XDSORITE/pairova/releases/download/v0.1.1/pairova-0.1.1-linux-arm64.deb)) |
| Fedora, openSUSE | [.rpm](https://github.com/XDSORITE/pairova/releases/download/v0.1.1/pairova-0.1.1-linux-x86_64.rpm) ([ARM](https://github.com/XDSORITE/pairova/releases/download/v0.1.1/pairova-0.1.1-linux-aarch64.rpm)) |
| Arch, Manjaro | [.pkg.tar.zst](https://github.com/XDSORITE/pairova/releases/download/v0.1.1/pairova-0.1.1-linux-x86_64.pkg.tar.zst) |
| Other Linux (glibc 2.35 or newer) | [.tar.gz](https://github.com/XDSORITE/pairova/releases/download/v0.1.1/pairova-0.1.1-linux-x86_64.tar.gz) ([ARM](https://github.com/XDSORITE/pairova/releases/download/v0.1.1/pairova-0.1.1-linux-aarch64.tar.gz)) |
| Android 8 and newer | [.apk](https://github.com/XDSORITE/pairova/releases/download/v0.1.1/pairova-0.1.1-android.apk) |

The Windows files are not signed yet, so Windows may warn about an unknown publisher. Choose **More info**, then **Run anyway**. You can check any file against `SHA256SUMS` in the release, or with `gh attestation verify FILE --repo XDSORITE/pairova`.

## Set it up

1. Install Pairova on both devices and connect them to the same network.
2. Open it, pick the other device and choose **Pair**.
3. Check that both screens show the same six digits, and confirm on both.

On Android, the first screen explains each permission before asking for it. Allow Pairova to run in the background, or the phone will disconnect when its screen is off.

## What it does

- **Files and folders.** Pairova tries Ethernet, Wi-Fi, Wi-Fi Direct and VPN at the same time and uses the quickest. Interrupted transfers continue where they stopped.
- **Right-click to send** from Windows Explorer, Dolphin, GNOME Files, Nemo, Caja and Thunar. On Android, use Share in any app.
- **Shared clipboard.** Copy on one computer, then paste on another or on your phone. Going the other way takes one tap on the phone, because Android doesn't let apps read the clipboard in the background.
- **Phone notifications.** Read them on your computer. Dismiss one and it goes away on both.
- **Remote control.** Pause music or change the volume on another device, or use your phone as a touchpad and keyboard. The touchpad stays off until you allow it on the computer.
- **Lost phone.** Make it ring from your computer and check its battery.

The background service uses little memory because the window is a separate program that closes completely. In a test on Linux the service took 12 MB of memory with one device connected and used no measurable CPU while idle. The window takes another 24 MB while it is open. On an Android emulator the app took 31 MB and also used no measurable CPU during a minute with the screen off.

## From the terminal

```sh
pairova devices                 # paired devices and whether they are connected
pairova send photo.jpg Trip/    # send files and folders
pairova clip                    # send the clipboard
pairova decoder install         # download the video decoder without being asked
pairova setup                   # add file manager menus (packages do this for you)
```

## Privacy

Pairova sends your data only to devices you paired. It has no servers, collects nothing and doesn't check for updates.

There is one download, and most Windows PCs don't need it. Showing a phone's screen on a computer needs a video decoder. Windows has one, and Pairova uses it. On Linux, and on Windows if its decoder is missing (as in the N editions) or doesn't start, Pairova asks the first time, and then gets OpenH264 (about 0.6 MB) from Cisco's server. Like any server, Cisco's sees your IP address and which file was fetched. Pairova only keeps and uses the exact file it knows. You can remove it in Settings. If you never show a phone's screen, nothing is downloaded.

OpenH264 Video Codec provided by Cisco Systems, Inc. Its licence is in [NOTICE](NOTICE) and in Pairova's settings. It covers personal use.

## If devices don't see each other

- Put both on the same network. Guest Wi-Fi often keeps devices apart.
- Allow port 47110 (TCP and UDP) through the firewall:
  - Ubuntu: `sudo ufw allow Pairova`
  - Fedora: `sudo firewall-cmd --permanent --add-service=pairova && sudo firewall-cmd --reload`
  - Windows: keep the firewall option ticked in the installer.
- Choose **Add by IP address** and type the address shown in Settings on the other device.

## What is tested

Every build goes through these checks:

| System | Checked |
| --- | --- |
| Windows x64 and ARM | Installing, pairing, clipboard, Explorer menu, sending a folder, the window, remote pointer and uninstalling |
| Fedora, openSUSE, Arch, Debian, Ubuntu | Installing the package, starting the service and uninstalling |
| Android 16 (emulator) | Permissions screen, pairing, files both ways, clipboard both ways, notifications, ringing, staying connected with the screen off, and reconnecting after losing Wi-Fi |

By hand, Pairova has also sent files between Linux and Windows both ways, and the full desktop app has been tried on Linux with KDE.

**Not tested yet:** any physical phone (Android has only run on an emulator so far), Wi-Fi Direct, and battery life over a whole day. If you try any of these, [tell us how it went](https://github.com/XDSORITE/pairova/issues).

## How it works

Devices announce themselves on the local network over UDP and connect over TCP with TLS 1.3. Each has its own key, and a paired device is recognised by that key. The six-digit code is made from both keys, fresh random numbers from each side and the TLS session itself, so it differs if anyone sits in between. Until a device is paired, all it can do is ask.

The shared core and the desktop app are written in Rust, the Android app in Kotlin on top of the same core.

| Folder | Contents |
| --- | --- |
| `crates/core` | Discovery, pairing, encryption and transfers |
| `crates/desktop` | Windows and Linux app |
| `crates/android`, `android` | Android app |
| `packaging`, `site` | Installers and website |

### Build it

```sh
cargo test --workspace --exclude pairova-android
cargo build --release -p pairova        # target/release/pairova

android/build-native.sh                 # needs cargo-ndk and the Android NDK
cd android && ./gradlew assembleRelease
```

## Licence

Made by [XDSORITE](https://github.com/XDSORITE). Pairova is free software under the [GPL-3.0](LICENSE), with the extra terms in [NOTICE](NOTICE): if you share a copy or a modified version, keep the credit to XDSORITE visible and say what you changed.
