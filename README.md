<h1 align="center"><img src="assets/banner.png" width="100%" alt="Aerra Voice · Dictation and translation for Windows and Mac"></h1>

<p align="center">
  <a href="https://voice.aerra.io/">Website</a> &nbsp;·&nbsp;
  <a href="#download-0131">Download</a> &nbsp;·&nbsp;
  <a href="#quick-start">Quick start</a> &nbsp;·&nbsp;
  <a href="#translate-in-any-app">Translation</a> &nbsp;·&nbsp;
  <a href="#live-captions">Captions</a> &nbsp;·&nbsp;
  <a href="#privacy">Privacy</a> &nbsp;·&nbsp;
  <a href="#source-and-license">Source</a> &nbsp;·&nbsp;
  <a href="https://github.com/BapeJKM/aerra-voice/releases/tag/aerra-voice-v0.1.33">Release notes</a>
</p>

Hold a key, say what you want to write and let go. The text appears where your cursor is, in any app: a chat, an email, a code editor, a form.

On Windows, select a message and press **Left Ctrl + Left Shift + W** to read it in your language. Type your reply, select it and press **Left Ctrl + Left Shift + Q** to replace it with the translation. On either platform, you can also dictate a reply in your language and paste it in another.

On Windows, live captions show what a video, a call or your microphone is saying, with a translation if you want one.

Speech recognition runs on your computer and works offline. Translation uses your own [OpenRouter key](https://openrouter.ai/settings/keys) or a model you download. Read-aloud needs the key.

## Download 0.1.33

| Platform | Installer | Dictation key |
| :--- | :--- | :--- |
| Windows 10 and 11, x64 | [**Download for Windows**](https://github.com/BapeJKM/aerra-voice/releases/download/aerra-voice-v0.1.33/AerraVoiceSetup-0.1.33.exe) · EXE | <kbd>Left Ctrl</kbd> + <kbd>Left Win</kbd> |
| macOS 13.3+, Apple silicon | [**Download Mac preview**](https://github.com/BapeJKM/aerra-voice/releases/download/aerra-voice-v0.1.33/AerraVoice-0.1.33-macOS-arm64.dmg) · DMG | <kbd>Right Option</kbd> |

The Windows installer is unsigned, so SmartScreen may ask you to confirm. The Mac preview has an ad hoc signature and Apple has not notarized it. The [release notes](https://github.com/BapeJKM/aerra-voice/releases/tag/aerra-voice-v0.1.33) list file checksums.

## Windows shortcuts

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
- **Prompt for AI tools.** On Windows, dictate a request, select it and run the text action **Prompt**. It rebuilds what you said as a task with the goal first, and gives each job in a long dictation its own section. It needs a general model, for example Luna through OpenRouter. The keys are on the **Hotkeys** page.
- **Dictionary and snippets.** Add names and terms you use often so they are spelled right. Local models such as GigaAM, Parakeet Ultra and TranscribePsy2 also listen for them. Save a full sign-off as a snippet and say "my signature" to insert it.
- **History.** Search everything you dictated and translated, filter by action (dictation, translation, voice translation) and copy a text again if it didn't land where you wanted.
- **Usage.** See words dictated, time saved compared with typing at 40 words per minute, your speaking speed, daily streaks, and how many translations you made with each feature.

## Translate in any app

Aerra Voice translates with the same service as [Aerra Translator](https://translate.aerra.io), with the same models and the same languages.

- **Replace in place.** Select part of what you wrote or leave the field as it is. The shortcut replaces the selection, or the whole field when nothing is selected. <kbd>Ctrl</kbd> + <kbd>Z</kbd> brings the original back.
- **Translate window.** A window for anything else, small or on the whole screen: type, paste or dictate, press Enter. A long text, up to 50,000 characters, appears part by part, each paragraph next to its translation. Swap languages, pick the model, edit the result, copy it or listen to it.
- **My languages.** Pin the languages you use with the pin next to each name. Pinned languages stay at the top of both lists. When your text is already in the target language, Aerra Voice translates it into the next language on your list.
- **Tone.** **Normal** stays close to the original. **Chat** sounds like a message a person would send. **Raw** reads like a quick text to a friend and keeps slang.
- **Form of address.** Choose formal or informal, for example *Sie* or *du* in German and *вы* or *ты* in Russian. **Auto** keeps the original.
- **Models.** Start with Terra, Sol or Luna, or search any OpenRouter chat model. TranslateGemma works offline after a download; the smallest version is about 2.5 GB.
- **Glossary.** Save how a word should be translated for each language pair.
- **Read aloud.** Listen to a translation in the popup or the translate window. Pause, stop, change the speed or the voice, or have every translation read automatically.

| [Translate window](assets/quick.png) | [Hotkeys](assets/hotkeys.png) |
| :--- | :--- |
| [![Translate window with a German text and its English translation](assets/quick.png)](assets/quick.png) | [![Hotkeys page with the dictation keys lit on the keyboard](assets/hotkeys.png)](assets/hotkeys.png) |

[![Translation settings: My languages, target language, tone, form of address, glossary and live translation](assets/translate.png)](assets/translate.png)

On Mac, the translate window and the next-language shortcut have default keys, and you can give dictation with translation a key of your own. Translating selected text in other apps is available on Windows, and so is **Correct keyboard layout**, which fixes a word typed in the wrong layout, for example `ghbdtn` instead of `привет`. It is on by default. Turn it off in Settings or list the apps to skip.

## Live captions

Windows only. Open **Subtitles**, choose what to listen to (one app, all computer audio or a microphone) and start. App and computer audio may not work on Windows 10; the microphone does. Two lines of text stay on top of your other windows.

[![Subtitles page with English captions and a Spanish translation over a video, and the transcript below](assets/captions.png)](assets/captions.png)

- **Original, translation or both.** The speech model runs on your computer. Pick the translation model for each session.
- **Nothing instead of a guess.** Speech models tend to turn music, game sound and laughter into invented phrases. When the speech was not clearly recognized, the captions stay empty. Shouts over loud sound can be missed for the same reason.
- **Click a word** while the toolbar is visible to see its translation in context and save it to your vocabulary.
- **Read back.** Scroll through what was said and export it as TXT or SRT. The transcript is discarded when you stop unless you choose to keep it.
- **Size and place.** Text follows the size of your screen until you set your own size. Drag the captions anywhere, change colors and outline, or hide the toolbar.

## Also in your browser: Aerra Translator

Working in Chrome or on a computer without Aerra Voice? [**Aerra Translator**](https://github.com/BapeJKM/aerra-translator) gives you the same translation on the web and in a Chrome extension: translate selected text on any page, look up a word, practice pronunciation, talk through a two-way conversation and keep a personal glossary. Open [translate.aerra.io](https://translate.aerra.io) and add your key.

## Privacy

**Local dictation needs no account.** Recognition, cleanup and translation have separate settings, so you decide what leaves your computer.

| Your choice | What goes to OpenRouter |
| :--- | :--- |
| Local recognition, local cleanup or cleanup off | Nothing |
| Cloud recognition | Recorded audio and, when supported, terms from your dictionary |
| Cloud cleanup | The transcript and your cleanup instructions |
| Translation with a cloud model and read-aloud | The text you translate or play, through translate.aerra.io |
| Captions with a local model | Nothing. With a cloud translation model, the recognized text. Audio is sent only if you pick cloud recognition |
| Translation with a downloaded model | Nothing |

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

On Windows, version 0.1.25 and later check for updates automatically. Click **Update** on Home to install the new version and restart Aerra Voice. To check manually, open **Settings > About**.

Versions up to 0.1.24 have no automatic updates. Install the current version over them once, then use **Update** on Home for future versions. On the Mac, download the new disk image and replace the app. Your settings, dictionary and history stay in every case. Older builds are under [All releases](https://github.com/BapeJKM/aerra-voice/releases).

</details>

## Source and license

Explore the [Rust and Tauri application](src-tauri/src), the [desktop interface](ui) and the [Windows build instructions](src-tauri/README.md).

To build for Apple silicon, run the [macOS workflow](.github/workflows/macos.yml) from the Actions tab in your fork. It prepares the native libraries, runs the tests, transcribes synthesized speech and uploads the disk image as a workflow artifact.

Download `AerraVoice-0.1.33-source.zip` for both Windows and macOS from the [0.1.33 release](https://github.com/BapeJKM/aerra-voice/releases/tag/aerra-voice-v0.1.33).

Aerra Voice is free software. You can redistribute it and modify it under the [GNU General Public License, version 3 only](LICENSE) (GPL-3.0-only). It comes without any warranty, including the implied warranties of merchantability and fitness for a particular purpose. [Third-party components](THIRD_PARTY.md), fonts, [keyboard recordings](ui/js/sounds/CREDITS.md) and separately downloaded models keep their own licenses.

---

Made by Herman Maliarenko · [GitHub](https://github.com/BapeJKM) · [LinkedIn](https://www.linkedin.com/in/herman-maliarenko)
