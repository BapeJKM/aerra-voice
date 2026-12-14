<h1 align="center"><img src="assets/banner.png" width="100%" alt="Aerra Voice · Dictation and translation for Windows and Mac"></h1>

<p align="center">
  <a href="https://voice.aerra.io/">Website</a> &nbsp;·&nbsp;
  <a href="#download-0124">Download</a> &nbsp;·&nbsp;
  <a href="#quick-start">Quick start</a> &nbsp;·&nbsp;
  <a href="#translate-in-any-app">Translation</a> &nbsp;·&nbsp;
  <a href="#privacy">Privacy</a> &nbsp;·&nbsp;
  <a href="#source-and-license">Source</a> &nbsp;·&nbsp;
  <a href="https://github.com/BapeJKM/voice-typer-releases/releases/tag/aerra-voice-v0.1.28">Release notes</a>
</p>

Hold a key, say what you want to write and let go. The text appears where your cursor is, in any app: a chat, an email, a code editor, a form.

The same app translates. Select a message you received and read it in your language. Write your reply in your own language and press one shortcut to replace it with the translation. Or skip the keyboard: speak in your language and Aerra Voice pastes the translated text. No browser tab, no copying into a chat with an AI model and back.

Speech recognition runs on your computer and works offline. Translation and read-aloud use your own [OpenRouter key](https://openrouter.ai/settings/keys).

## Download 0.1.28

| Platform | Installer | Dictation key |
| :--- | :--- | :--- |
| Windows 10 and 11, x64 | [**Download for Windows**](https://github.com/BapeJKM/voice-typer-releases/releases/download/aerra-voice-v0.1.28/AerraVoiceSetup-0.1.28.exe) · EXE | <kbd>Left Ctrl</kbd> + <kbd>Left Win</kbd> |
| macOS 13.3+, Apple silicon | [**Download Mac preview**](https://github.com/BapeJKM/voice-typer-releases/releases/download/aerra-voice-v0.1.28/AerraVoice-0.1.28-macOS-arm64.dmg) · DMG | <kbd>Right Option</kbd> |

The Windows installer is unsigned, so SmartScreen may ask you to confirm. The Mac preview has an ad hoc signature and Apple has not notarized it. The [release notes](https://github.com/BapeJKM/voice-typer-releases/releases/tag/aerra-voice-v0.1.28) list file checksums.

## What you get in one app

| You want to | Do this | Default keys on Windows |
| :--- | :--- | :--- |
| Write without typing | Hold the keys, speak, let go | <kbd>Left Ctrl</kbd> + <kbd>Left Win</kbd> |
| Record a long note hands-free | Press <kbd>Space</kbd> while holding the keys | <kbd>Space</kbd> |
| Reply in another language | Write in yours, select it or leave the field as is, press the shortcut | <kbd>Left Ctrl</kbd> + <kbd>Left Shift</kbd> + <kbd>Q</kbd> |
| Read a message you received | Select it and press the shortcut. A small popup shows the translation | <kbd>Left Ctrl</kbd> + <kbd>Left Shift</kbd> + <kbd>W</kbd> |
| Speak and get the translation | Hold the keys, speak your language, let go | <kbd>Left Ctrl</kbd> + <kbd>Left Shift</kbd> + <kbd>V</kbd> |
| Translate something quickly | Open the translate window, type, paste or dictate with the microphone, press Enter | <kbd>Left Ctrl</kbd> + <kbd>Left Shift</kbd> + <kbd>T</kbd> |
| Switch the target language | Jump to the next language in My languages | <kbd>Left Ctrl</kbd> + <kbd>Left Shift</kbd> + <kbd>E</kbd> |

Every shortcut has its own **Change** button on the **Hotkeys** page. If a combination is already taken, Aerra Voice names the command that uses it. Shortcuts work in the apps you write in. Inside the Aerra Voice window they show a short note instead.

[![Home with the dictation shortcut, word counts and recent dictations](assets/home.png)](assets/home.png)

## Quick start

1. **Install the app.** On Windows, run the EXE. On Mac, open the DMG, drag Aerra Voice to Applications and allow microphone and Accessibility access.
2. **Pick a speech model.** Setup recommends one for your computer. After the download, dictation works offline.
3. **Try a sentence.** Click into any app, for example a chat or a notes window, hold your keys, speak and let go. Under **Settings > Text output**, choose **Typing** to see phrases appear while you talk, or **Pasting** to insert the whole message when you stop.
4. **Add your OpenRouter key** under **Settings** to turn on translation, cloud models and read-aloud. **Setup guide** next to the field walks through the account, credits and a key with a spending limit, and the app shows how much of the limit is left.

<kbd>Esc</kbd> cancels a recording.

## Dictation

- **Offline recognition.** Download a local speech model once and dictate without an internet connection. If your computer has a graphics card, local models use it. You can also choose a cloud model through OpenRouter.
- **AI cleanup.** A local or cloud model removes filler words and fixes punctuation. Edit the instructions to control how it treats your words.
- **Dictionary and snippets.** Add names and terms you use often so they are spelled right. Save a full sign-off as a snippet and say "my signature" to insert it.
- **History.** Search everything you dictated and translated, filter by action (dictation, translation, voice translation) and copy a text again if it didn't land where you wanted.
- **Usage.** See words dictated, time saved compared with typing at 40 words per minute, your speaking speed, daily streaks, and how many translations you made with each feature.

## Translate in any app

Aerra Voice translates with the same service as [Aerra Translator](https://translate.aerra.io), with the same models and the same languages.

- **Replace in place.** Select part of what you wrote or leave the field as it is. The shortcut replaces the selection, or the whole field when nothing is selected. <kbd>Ctrl</kbd> + <kbd>Z</kbd> brings the original back.
- **Translate window.** A small window for anything else: type or paste, press Enter. Swap languages, pick the model, copy the result or listen to it.
- **My languages.** Pin the languages you use with the pin next to each name. Pinned languages stay at the top of both lists. When your text is already in the target language, Aerra Voice translates it into the next language on your list.
- **Tone.** **Normal** stays close to the original. **Chat** sounds like a message a person would send. **Raw** reads like a quick text to a friend and keeps slang.
- **Form of address.** Choose formal or informal, for example *Sie* or *du* in German and *вы* or *ты* in Russian. **Auto** keeps the original.
- **Models.** Start with Terra, Sol or Luna, or search any OpenRouter chat model.
- **Read aloud.** Listen to a translation in the popup or the translate window. Pause, stop, change the speed or the voice, or have every translation read automatically.

| [Translate window](assets/quick.png) | [Hotkeys](assets/hotkeys.png) |
| :--- | :--- |
| [![Translate window with pinned languages at the top of the list](assets/quick.png)](assets/quick.png) | [![Hotkeys page with a Change button for each command](assets/hotkeys.png)](assets/hotkeys.png) |

[![Translation settings: My languages, target language, model, tone, form of address and read-aloud voice](assets/translate.png)](assets/translate.png)

On Mac, the translate window and the next-language shortcut have default keys, and you can give dictation with translation a key of your own. Translating selected text in other apps is available on Windows.

## Also in your browser: Aerra Translator

Working in Chrome or on a computer without Aerra Voice? [**Aerra Translator**](https://github.com/BapeJKM/aerra-translator) gives you the same translation on the web and in a Chrome extension: translate selected text on any page, look up a word, practice pronunciation, talk through a two-way conversation and keep a personal glossary. Open [translate.aerra.io](https://translate.aerra.io) and add your key.

## Privacy

**Local dictation needs no account.** Recognition, cleanup and translation have separate settings, so you decide what leaves your computer.

| Your choice | What goes to OpenRouter |
| :--- | :--- |
| Local recognition, local cleanup or cleanup off | Nothing |
| Cloud recognition | Recorded audio and, when supported, terms from your dictionary |
| Cloud cleanup | The transcript and your cleanup instructions |
| Translation and read-aloud | The text you translate or play, through translate.aerra.io |

Your key stays in the Windows Credential Manager or the macOS Keychain. Delete saved text under **History**. Turn off **Keep the text in the clipboard** under **Settings > Text output** if you share your computer.

## Common questions

<details>
<summary><strong>Why does Typing take a moment?</strong></summary>

Aerra Voice waits for a short phrase before typing it. With AI cleanup on, each phrase also goes through the editor. The first phrase can take longer while the models load.

</details>

<details>
<summary><strong>What if my text didn't appear?</strong></summary>

Open **History**, copy the text, click in the field and paste. On Mac, check microphone and Accessibility permissions. If another app uses the same shortcut, change it on the **Hotkeys** page.

</details>

<details>
<summary><strong>Does translation cost anything?</strong></summary>

Aerra Voice is free. OpenRouter bills your account for each translation and read-aloud request at the model's price. Dictation with local models costs nothing.

</details>

<details>
<summary><strong>How do I update?</strong></summary>

On Windows, from 0.1.25 on, the app updates itself. It checks for a new version shortly after it starts and every few hours. When one is out, Home shows it with an **Update** button: the app downloads the installer, checks its signature, installs it and restarts. You can also check by hand in **Settings > About**.

Versions up to 0.1.24 have no automatic updates. Install the current version over them once, and later versions arrive on their own. On the Mac, download the new disk image and replace the app. Your settings, dictionary and history stay in every case. Older builds are under [All releases](https://github.com/BapeJKM/voice-typer-releases/releases).

</details>

## Source and license

Explore the [Rust and Tauri application](src-tauri/src), the [desktop interface](ui) and the [Windows build instructions](src-tauri/README.md).

To build for Apple silicon, run the [macOS workflow](.github/workflows/macos.yml) from the Actions tab in your fork. It prepares the native libraries, runs the tests, transcribes synthesized speech and uploads the disk image as a workflow artifact.

Source ZIPs for each platform are attached to the [0.1.28 release](https://github.com/BapeJKM/voice-typer-releases/releases/tag/aerra-voice-v0.1.28).

Aerra Voice is free software. You can redistribute it and modify it under the [GNU General Public License, version 3 only](LICENSE) (GPL-3.0-only). It comes without any warranty, including the implied warranties of merchantability and fitness for a particular purpose. [Third-party components](THIRD_PARTY.md), fonts and separately downloaded models keep their own licenses.

---

Made by Herman Maliarenko · [GitHub](https://github.com/BapeJKM) · [LinkedIn](https://www.linkedin.com/in/herman-maliarenko)
