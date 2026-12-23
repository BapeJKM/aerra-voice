"""Draw the package icons from ui/icons/voice.svg. Run it again only when the logo changes.

  python -B -X utf8 src-tauri/msix/assets.py
"""
from pathlib import Path

from playwright.sync_api import sync_playwright

HERE = Path(__file__).resolve().parent
LOGO = (HERE.parents[1] / "ui/icons/voice.svg").read_text(encoding="utf-8")
# Name: width, height, part of the height the logo takes.
TILES = {
    "StoreLogo": (50, 50, 1),
    "Square44x44Logo": (44, 44, 1),
    "Square150x150Logo": (150, 150, 0.6),
    "Wide310x150Logo": (310, 150, 0.6),
}
SCALES = (100, 125, 150, 200, 400)
# Taskbar, Start list and Alt+Tab take these. "unplated" keeps Windows from adding a square.
SIZES = (16, 20, 24, 30, 32, 36, 40, 48, 64, 96, 256)


def main() -> None:
    out = HERE / "assets"
    count = 0
    with sync_playwright() as p:
        browser = p.chromium.launch()
        page = browser.new_page()

        def draw(name: str, width: int, height: int, part: float) -> None:
            nonlocal count
            page.set_viewport_size({"width": width, "height": height})
            side = round(height * part)
            page.set_content(
                "<style>html,body{margin:0;height:100%;background:transparent}"
                "body{display:grid;place-items:center}"
                f"svg{{display:block;width:{side}px;height:{side}px}}</style>{LOGO}"
            )
            page.screenshot(path=str(out / f"{name}.png"), omit_background=True)
            count += 1

        for name, (width, height, part) in TILES.items():
            for scale in SCALES:
                draw(f"{name}.scale-{scale}", round(width * scale / 100), round(height * scale / 100), part)
        for size in SIZES:
            for form in ("unplated", "lightunplated"):
                draw(f"Square44x44Logo.targetsize-{size}_altform-{form}", size, size, 1)
        browser.close()
    print(f"{count} icons in {out}")


if __name__ == "__main__":
    main()
