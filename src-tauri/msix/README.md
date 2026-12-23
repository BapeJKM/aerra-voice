# Microsoft Store package

An MSIX built from the same files as the installer. Microsoft signs it for free after
certification, an EXE in the Store needs a paid certificate
([package requirements](https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/app-package-requirements)).

```powershell
./src-tauri/package.ps1 -TargetDirectory C:\Temp\av-slate-target -SignedUpdates   # both builds share this step
./src-tauri/msix/pack.ps1 -TargetDirectory C:\Temp\av-slate-target                # writes release/msix/<version>-<time>/
```

## Before the first upload
1. Done 2026-12-23: the name "Aerra Voice" is reserved and `identity.json` holds the values from
   "Product identity" in Partner Center. They must match it exactly.
2. Privacy policy at https://voice.aerra.io/privacy, source `landing/public/privacy.html` next to this repository. Policy 10.5.1 asks every Win32 product for one.
3. Live generative AI (policy 11.16): say so in the description and in Partner Center, and give
   people a way to report bad output: Settings, About opens an email to contact.aerra.ai@gmail.com.
4. `runFullTrust` needs a reason in Submission options: a global hotkey, text inserted into
   other programs, audio capture.
5. Windows App Certification Kit: `certify.ps1`, needs an administrator.
   First run 2026-12-23: 3 of 24 tests failed and DPI got a warning, only because this PC starts
   `taskkill` instead of the kit's `aitstatic.exe`. The script now lifts that block for the run.
   Second run: PASS. One optional test, "Blocked executables", lists our calls that start a program
   (the editor, a link in the browser); Microsoft treats optional tests as information only.

## How the package differs from the installer
The executable is the same, `desktop/startup.rs` detects the package at run time.

| Part | Installer | Store package |
|---|---|---|
| Updates | own updater, GitHub | the Store. `check_update` answers `update_store` |
| Start with Windows | Run key | startup task `AerraVoiceStartup`. When the user switched it off in Windows, only Windows can switch it on again: `autostart_blocked`. A PC without the values `EnableFullTrustStartupTasks`, `EnableUwpStartupTasks` (2), `SupportFullTrustStartupTasks`, `SupportUwpStartupTasks` (1) under `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System` reports the task as disabled by policy: `autostart_policy` |
| Files under `%APPDATA%\AerraVoice` | real folder | when an installed copy left this folder, the package reads and writes it, so both share settings, history and models, and removing the package keeps it. Without it Windows makes a private folder and deletes it with the package (both checked 2026-12-23) |
| Chrome native host | `aerra-voice.exe` in its folder | alias `%LOCALAPPDATA%\Microsoft\WindowsApps\aerra-voice.exe`; `register-tab.ps1` uses it. Developers only: run the script from the repository, Store users have no step for tab captions yet |
| CUDA runtime (`install-cuda.ps1`) | optional | not possible, package files are read-only |

Someone who moves from the installer to the Store has to uninstall the old copy. Its Run key
stays otherwise, the package cannot delete it, and the old copy keeps starting with Windows.

WebView2 is part of Windows 11. The installer downloads it on an older Windows 10, the package
cannot: without it no window opens there.

`unvirtualizedResources` is left out on purpose: Microsoft reserves it for certain games and
nothing here needs it.

Version: the Store refuses a leading 0 and keeps the fourth number, so 0.1.30 becomes 1.1.30.0
(major plus one). It stays in order when the app itself reaches 1.0.0.

## Test without the Store
Turn on Developer Mode in Windows, then:

```powershell
./src-tauri/msix/pack.ps1 -TargetDirectory C:\Temp\av-slate-target -Layout
Add-AppxPackage -Register <layout folder>\AppxManifest.xml
```

Quit the installed copy first, both use the same single-instance lock. They also share the data
folder: copy `%APPDATA%\AerraVoice` before the test and compare it after.

Checked 2026-12-23 on Windows 11 with the real identity: install and removal, dictation into another
program, a global shortcut, local cleanup, a model download, captions from a program, the update
answer, the saved key, the first start with an empty data folder, both links in About, and tab captions through the alias with a script that speaks Chrome's
protocol. Not checked: start with Windows (that PC blocks it by policy), Chrome itself with the
extension.

Remove with `Get-AppxPackage AerraAI.AerraVoice | Remove-AppxPackage`; that also deletes what the
package wrote to its private folder.
