# OCR Screen

### [⬇ Download ekran-ocr.exe (Windows 10/11, x64)](https://github.com/barisst/OCR-Screen/releases/latest/download/ekran-ocr.exe)

A tiny background tool for Windows that turns any part of your screen into **selectable text** — placed exactly on top of the original text, at the same position and size.

Press a hotkey, drag over an area, and the text appears in place. Select it, copy it, done.

- **~230 KB** single `.exe`, no installer, no dependencies
- **~1.5 MB** memory while idle in the background
- Uses the **built-in Windows OCR engine** — nothing is sent anywhere, works offline
- Written in Rust using the Win32 API directly

---

## Usage

1. Run `ekran-ocr.exe`. A blue icon appears in the system tray (next to the clock).
2. Press **Ctrl+Shift+O** or **click the tray icon**.
3. Drag to select an area. The screen freezes and dims; your selection stays bright.
4. Each recognized line is drawn **right on top of the original text**, and you can select it like normal text.

| Action | How |
|---|---|
| Start OCR | `Ctrl+Shift+O` or left-click the tray icon |
| Scan the whole screen | **Tüm ekranı tara** (Scan entire screen) button, before selecting an area |
| Cancel | `Esc`, right-click, or the **✕** button |
| Select text | Drag across lines · double-click = word · `Shift`+click = extend |
| Select all | `Ctrl+A` |
| Copy | `Ctrl+C` (copies everything if nothing is selected) |
| Copy one line | Right-click on a text box (its frame flashes green) |
| Copy all and close | **Tümünü kopyala** (Copy all) button |
| Copy selection and close | **Seçileni kopyala** (Copy selected) button, shown when text is selected |

### On-screen controls

- A **blue glow** around the screen edges shows that OCR mode is active.
- The pill-shaped button at the bottom center changes with the current state: *Tüm ekranı tara* (scan) → *Taranıyor…* (scanning) → *Tümünü kopyala* (copy all), plus *Seçileni kopyala* (copy selected) when text is selected. The UI is currently in Turkish.
  If your selection or the text under the cursor is where the button is, the button moves to the top center.
- Hovering a text box draws a blue frame around it.
- On dark backgrounds the text boxes are light with dark text; on light backgrounds they are black with white text. This is decided per line.

### Tray menu (right-click the icon)

- **Alan seç** (Select area) — same as the hotkey
- **Windows başlangıcında çalıştır** (Run at startup) — on by default, turn it off any time
- **Kısayol** (Hotkey) — pick a preset (`Ctrl+Shift+O`, `Ctrl+Alt+O`, `Alt+Q`, `Shift+Win+O`) or **Yeni kısayol belirle…** (set new hotkey) and press any combination
- **Çıkış** (Exit)

Settings are stored in `HKCU\Software\EkranOcr`.

> **Tip:** Windows may put new tray icons into the hidden overflow area (`^`). Drag the icon onto the taskbar to keep it visible.

---

## OCR languages

The tool uses the OCR languages installed on your Windows (your user profile languages first). To add one:
**Settings → Time & language → Language & region → Add a language**, then make sure *Optical character recognition* is included.

## Accuracy notes

- Text is first recognized at its real size, which gives the best result for normal text. If the text is small (under ~18 px) or nothing is found, the image is upscaled 2× and recognized again.
- Images are converted to grayscale and inverted on dark themes before recognition.
- Icons that look like letters (for example a `⌄` arrow read as `v`) can still be misread. This comes from the Windows OCR engine itself.

---

## Building from source

Requires the Rust toolchain (MSVC) on Windows.

```powershell
cargo build --release
```

The executable is written to `target\release\ekran-ocr.exe`.

Run the tests:

```powershell
cargo test --release
```

### Project layout

| File | Purpose |
|---|---|
| `src/main.rs` | Tray icon, hotkey, area selection, OCR pipeline, in-place text layer |
| `src/overlay.rs` | Anti-aliased vector drawing (SDF), layered windows, screen-edge glow |
| `src/button.rs` | Bottom-center action button (scan / copy all / copy selected / ✕) |
| `src/settings.rs` | Registry settings, startup entry, hotkey names and capture, tray icon |
