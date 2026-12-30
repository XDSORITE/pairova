# Microsoft Store version

Microsoft signs Store apps itself, so this version installs without the "unknown publisher" warning.

`pack.ps1` makes the package and `try.ps1` installs it and tests it. Both run in every build, on x64 and ARM. The result is the `to-store-x64` and `to-store-arm64` downloads of a build. They are unsigned, so they are only good for uploading.

## What differs from the installer version

| Part | Installer | Store |
| --- | --- | --- |
| Right-click menu | Registry entries | `crates/explorer`, declared in the package |
| "Send to" menu | Yes | No. Use the right-click menu |
| Start at sign-in | Registry | Declared in the package. Switch it off in Task Manager > Startup apps |
| Firewall | Local network only | Port 47110 only. A package can't limit a rule to the local network |
| Settings | `%LOCALAPPDATA%\Pairova` | `%LOCALAPPDATA%\Packages\<name>\LocalState`, removed on uninstall |
| Video decoder | Built into Windows. If that is missing, Cisco's in `decoder` in the settings folder | The same. `try.ps1` checks that both work there |
| Version | 0.1.1 | 1.1.1.0. The Store wants a first number above 0, so it is always one higher |

The two versions keep separate settings. Use one of them, not both.

## First submission

1. Open a free developer account at <https://storedeveloper.microsoft.com>.
2. In Partner Center choose **New product > MSIX or PWA app** and reserve the name `Pairova`. The reservation lasts three months.
3. Under **Product management > Product identity**, copy three values into the repository's variables (**Settings > Secrets and variables > Actions > Variables**). They are public, not secret.

   | Variable | Value |
   | --- | --- |
   | `STORE_NAME` | Package/Identity/Name |
   | `STORE_PUBLISHER` | Package/Identity/Publisher, starting with `CN=` |
   | `STORE_PUBLISHER_NAME` | Package/Properties/PublisherDisplayName |

4. Run the **Build** workflow and download `to-store-x64` and `to-store-arm64`.
5. Start a submission, upload both `.msix` files and paste the texts below.

   The pictures are `listing-device.png` and `listing-settings.png` in the `try-windows-x64` download.
6. Before submitting, install the package on a real PC once, sign out and in again, and check that the icon appears next to the clock without a window opening. The build machines can't sign in again, so they only check that Windows has it switched on. To install it, unpack the `.msix` with 7-Zip, turn on Developer Mode in Windows' settings and run `Add-AppxPackage -Register AppxManifest.xml` in that folder. Remove it afterwards.

## The video decoder

Showing a phone's screen uses the H.264 decoder built into Windows. Only where that is missing (the N editions) or doesn't start does Pairova download Cisco's OpenH264 library, after asking. The Store policies (7.20) allow that as far as we can tell, but the reviewer decides:

- 10.2.2 forbids code that changes what the app was described to do, so the description has to mention the phone screen and the possible download.
- 10.2.3 forbids offering unrelated software. This one only makes a feature work.
- 10.2.4 wants software that the main features depend on named at the start of the description. This is one extra feature, so the texts below name it further down.

When a version with phone screen control goes to the Store, add this to the description:

> See and control your phone's screen from your PC. On editions of Windows without a video decoder, such as Windows N, Pairova first asks to download OpenH264 (0.5 MB) from Cisco.

and this to the notes for certification:

> A phone's screen is shown with the H.264 decoder built into Windows, and nothing is downloaded. Only if Windows has no such decoder, as in the N editions, the app asks to download openh264-2.7.0-win64.dll or openh264-2.7.0-win-arm64.dll, signed by Cisco, from ciscobinary.openh264.org. Cisco's licence requires a separate download. The app loads the file only if its SHA-256 matches the one built into the app. It can be removed in Settings.

## Listing

**Category:** Utilities & tools

**Price:** Free

**Website:** https://xdsorite.github.io/pairova/

**Support contact:** https://github.com/XDSORITE/pairova/issues

**Privacy policy:** https://xdsorite.github.io/pairova/privacy.html

**Short description**

> Send files and folders, share the clipboard and see phone notifications between Windows, Linux and Android. Everything goes straight from device to device over your own network.

**Description**

> Pairova connects your PCs and phones over your own network. Pair two devices once by checking a six-digit code, and they find each other from then on.
>
> What you can do:
> - Send files and whole folders, from the window or by right-clicking them in File Explorer.
> - Copy on one device and paste on another.
> - See your phone's notifications on your PC and dismiss them there.
> - Pause music and change the volume on another device.
> - Use your phone as a touchpad and keyboard for your PC.
> - Make a lost phone ring.
>
> There is no account and no server. Connections are encrypted, and only devices you paired can connect. Pairova has no ads and collects nothing.
>
> Pairova runs in the background so your devices can reach this PC, and it starts when you sign in. You can switch that off in Task Manager under Startup apps. Its icon sits next to the clock.
>
> You need Pairova on the other device too. It is available for Windows, Linux and Android.
>
> Pairova is free software under the GNU General Public License, version 3. The source code is on GitHub.

**Features**

> Send files and folders between Windows, Linux and Android
> Shared clipboard
> Phone notifications on your PC
> Right-click menu in File Explorer
> Media controls and remote input
> No account, no server, no ads
> Encrypted connections between paired devices

**Keywords:** file transfer, clipboard sync, phone notifications, android, linux, local network, kde connect alternative

**Additional license terms**

> GNU General Public License, version 3, with additional terms under section 7. See https://github.com/XDSORITE/pairova/blob/main/LICENSE and https://github.com/XDSORITE/pairova/blob/main/NOTICE

**Why does the app need `runFullTrust`?**

> Pairova is a Win32 desktop app written in Rust. It needs full trust to keep a tray icon and a background process running, read and set the clipboard, read the files and folders the user picks to send and save received files in Downloads, move the pointer and type when the user has turned on remote input, and control media playback and volume. It runs with the user's normal rights and never asks for administrator rights.

**Notes for certification**

> Pairova connects two devices on the same local network, so testing needs a second one. Install the package on two PCs, or get the Linux or Android version from https://github.com/XDSORITE/pairova/releases. No account is needed.
> 1. Open Pairova on both devices. Each should list the other within a few seconds. If not, enter the other device's IP address.
> 2. Choose Pair and check that both show the same six-digit code. Accept on both.
> 3. Right-click a file in File Explorer and choose Send with Pairova. On Windows 11 it is in the main right-click menu.
> 4. Received files are saved in Downloads\Pairova.
> Closing the window leaves Pairova running in the background. To stop it, right-click its icon next to the clock and choose Quit.
