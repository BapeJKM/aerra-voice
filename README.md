<h1 align="center"><img src="assets/banner.png" width="100%" alt="Aerra Voice · Offline dictation for Windows and Mac"></h1>

<p align="center">
  <a href="https://voice.aerra.io/">Website</a> &nbsp;·&nbsp;
  <a href="https://bapejkm.github.io/voice-typer-releases/#tour">App tour</a> &nbsp;·&nbsp;
  <a href="#quick-start">Quick start</a> &nbsp;·&nbsp;
  <a href="#source-and-license">Source and license</a> &nbsp;·&nbsp;
  <a href="#privacy">Privacy</a> &nbsp;·&nbsp;
  <a href="https://github.com/BapeJKM/voice-typer-releases/releases/tag/aerra-voice-v0.1.7">Release notes</a>
</p>

Click where you want to write, hold a shortcut and speak. **Typing** adds short phrases at your cursor as you talk. **Paste** waits until you stop, then inserts the whole message.

## Download 0.1.7

| Platform | Installer | Hold to dictate |
| :--- | :--- | :--- |
| Windows x64 | [**Download for Windows** ↗](https://github.com/BapeJKM/voice-typer-releases/releases/download/aerra-voice-v0.1.7/AerraVoiceSetup-0.1.7.exe) · EXE | <kbd>Right Ctrl</kbd> |
| macOS 13.3+ · Apple silicon | [**Download Mac preview** ↗](https://github.com/BapeJKM/voice-typer-releases/releases/download/aerra-voice-v0.1.7/AerraVoice-0.1.7-macOS-arm64.dmg) · DMG | <kbd>Right Option</kbd> |

The Windows installer is unsigned. The Mac preview has an ad hoc signature and Apple has not notarized it. Your operating system may block installation. See the [release notes](https://github.com/BapeJKM/voice-typer-releases/releases/tag/aerra-voice-v0.1.7) for file checksums and test coverage.

## Quick start

1. **Install the app.** On Windows, run the EXE. On Mac, open the DMG, drag Aerra Voice to Applications and allow microphone and Accessibility access.
2. **Choose a speech model.** Download a recommended model during setup or open **Settings → Recognition**. Once downloaded, local models work offline.
3. **Try a sentence.** Click the **Try it** field on Home, hold your shortcut, speak and release. Pick **Typing** or **Pasting** under **Settings → Text**.

For a longer note, tap <kbd>↑</kbd> while holding the shortcut, then let go. Click **Stop** to finish or press <kbd>Esc</kbd> to cancel. Change your shortcut under **Settings → Hotkey**.

## Inside Aerra Voice

The examples below use sample dictations in the Windows interface.

[![Home with the practice field, word counts and recent dictations](assets/home.png)](assets/home.png)

| [Dictionary and snippets](assets/dictionary.png) | [Text and AI editing](assets/text.png) |
| :--- | :--- |
| [![Dictionary with custom spellings and spoken shortcuts](assets/dictionary.png)](assets/dictionary.png) | [![Local editing models and output options](assets/text.png)](assets/text.png) |
| Add names you use often. Save a full sign-off as a snippet and say “my signature” to insert it. | Choose OpenWhispr or Qwen for local cleanup. Edit the instructions to control how the model handles your words. |

## Privacy

**Local dictation works without an account.** Speech recognition and text editing have separate settings. You can run both on your computer or use your own OpenRouter key for either step.

| Your choice | What goes to OpenRouter |
| :--- | :--- |
| Local recognition with local editing or editing off | No audio or transcript |
| Cloud recognition | Recorded audio and, when supported, terms from your dictionary, even if you didn’t say them |
| Cloud AI editing | Transcript and editing instructions |

Review saved text under **History**. You can delete an entry or use **Clear history**. Turn off **Keep the text in the clipboard** under **Settings → Text** if you share your computer.

## Common questions

<details>
<summary><strong>Why does Typing take a moment?</strong></summary>

Aerra Voice listens for a short phrase before inserting it. With AI editing on, each phrase also passes through the editor. The first phrase can take longer while the models load.

</details>

<details>
<summary><strong>What if my text didn't appear?</strong></summary>

Check **History** before recording again. Copy the saved text, click in the destination field and paste. On Mac, check microphone and Accessibility permissions. If the shortcut is already in use, change it in **Settings → Hotkey**.

</details>

<details>
<summary><strong>How do I update or find an older installer?</strong></summary>

Install updates manually from [the download page](https://voice.aerra.io/#downloads). Find older Voice Typer builds under [All releases](https://github.com/BapeJKM/voice-typer-releases/releases), including [Voice Typer 1.1.1 for Mac](https://github.com/BapeJKM/voice-typer-releases/releases/download/v1.1.1/VoiceTyper.dmg).

</details>

## Source and license

Explore the [Rust and Tauri application](src-tauri/src), the [desktop interface](ui) and the [Windows build instructions](src-tauri/README.md).

To build for Apple silicon, run the [macOS workflow](.github/workflows/macos.yml) from the Actions tab in your fork. It prepares the native libraries, runs tests with synthesized speech and uploads the disk image as a workflow artifact. The image is signed ad hoc and is not notarized.

For version 0.1.7, use the platform-specific source ZIPs attached to the [release](https://github.com/BapeJKM/voice-typer-releases/releases/tag/aerra-voice-v0.1.7). The original release tag predates the source publication. The public source uses neutral sample text for a name and a city in the default snippets.

Aerra Voice is free software. You can redistribute it and modify it under the [GNU General Public License, version 3 only](LICENSE) (GPL-3.0-only). It comes without any warranty, including the implied warranties of merchantability and fitness for a particular purpose.

[Third-party components](THIRD_PARTY.md), fonts and separately downloaded models retain their own licenses.
