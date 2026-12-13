"""Prepare platform labels in the macOS bundle without modifying shared UI sources."""
from pathlib import Path
import shutil

source = Path(__file__).resolve().parent.parent / "ui"
output = Path(__file__).resolve().parent / "target" / "mac-ui"
shutil.copytree(source, output, dirs_exist_ok=True)
labels = output / "js/i18n.js"
text = labels.read_text(encoding="utf-8")
text = text.replace("the Windows credential store", "macOS Keychain")
text = text.replace("Windows", "macOS").replace(" Alt ", " Option ")
labels.write_text(text, encoding="utf-8")
settings = output / "js/pages/settings.js"
text = settings.read_text(encoding="utf-8").replace('"Vulkan"', '"Metal"')
settings.write_text(text, encoding="utf-8")
keys = output / "js/ipc.js"
text = keys.read_text(encoding="utf-8").replace(' Alt"', ' Option"').replace(' Win"', ' Command"')
keys.write_text(text, encoding="utf-8")
