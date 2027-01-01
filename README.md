<p align="center"><img src="docs/images/banner.svg" width="100%" alt="Rusty Scanner: Correct perspective and scan documents to PDF"></p>
<h1 align="center"><img src="docs/images/icon.svg" width="40" height="40" align="middle" alt=""> Rusty Scanner</h1>
<p align="center">
  <a href="https://github.com/rusty-win-tools/Scanner/actions/workflows/windows.yml"><img src="https://github.com/rusty-win-tools/Scanner/actions/workflows/windows.yml/badge.svg?branch=main" alt="Windows CI and release"></a>
  <a href="https://github.com/rusty-win-tools/Scanner/actions/workflows/security.yml"><img src="https://github.com/rusty-win-tools/Scanner/actions/workflows/security.yml/badge.svg?branch=main" alt="Repository security"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>
<p align="center"><a href="#windows-downloads">Install</a> &middot; <a href="#workflow">Workflow</a> &middot; <a href="#shortcuts">Shortcuts</a> &middot; <a href="#privacy">Privacy</a> &middot; <a href="#build">Build</a> &middot; <a href="https://github.com/rusty-win-tools/Scanner/blob/main/docs/images/icon.ico?raw=true">Windows icon</a></p>

Rusty Scanner turns phone pictures and live webcam frames into ordered document pages on Windows. Correct perspective, straighten lines, clean up shadows, read text and export scans without sending them to a service.

## Windows downloads

Choose the download that matches **Settings > System > About > System type**. No GitHub account is required.

| Your PC | Installer | Portable |
| --- | --- | --- |
| Intel or AMD (x64) | [Install x64](https://github.com/rusty-win-tools/Scanner/releases/latest/download/Scanner-windows-x64.msi) | [x64 ZIP](https://github.com/rusty-win-tools/Scanner/releases/latest/download/Scanner-windows-x64.zip) |
| Windows on Arm (ARM64) | [Install ARM64](https://github.com/rusty-win-tools/Scanner/releases/latest/download/Scanner-windows-arm64.msi) | [ARM64 ZIP](https://github.com/rusty-win-tools/Scanner/releases/latest/download/Scanner-windows-arm64.zip) |

- **Installer:** Close the app before updating. Run the MSI, then open **Rusty Scanner** from Start. It installs for your account only. Uninstall in **Settings > Apps** without removing your data or portable copies.
- **Portable:** Extract the **entire ZIP** into a new folder and run `Scanner.exe`. Keep `rusty-scanner-engine.exe`, the runtime, resources and subfolders together.

Both formats contain the WinUI 3 app, its local Rust engine, .NET and the Windows App SDK.
`Scanner.exe` alone is not a portable copy. To check the download in PowerShell, run
`Get-FileHash .\Scanner-windows-x64.msi -Algorithm SHA256`, replacing the filename with your MSI or ZIP.
Compare the hash with the entry in [SHA256SUMS.txt](https://github.com/rusty-win-tools/Scanner/releases/latest/download/SHA256SUMS.txt) from the same release.

## Workflow

1. Drop photos anywhere or choose **Import photos**. For a webcam, open **Scan → Find cameras**, select one and choose **Start camera**. Frame the paper, then capture. Each capture stops the camera.
2. Check the numbered corners in **Edit**. Drag them around the page clockwise, starting at top left. The magnifier helps position the edges; crossed or collapsed selections are rejected.
3. Switch to **Result** to inspect the correction. Adjust orientation and finish. Add the rest of the pages, then order them in **Pages**.
4. Optionally recognize text in **Text**. Proofread it. In **Export**, choose a file name, format, scope and output folder. Export both images and text if you want both; the working document is not saved between runs.

## Usage

**Scan** sets the default filter and whether to use detected edges for new pages. **Auto crop** restores the detected quadrilateral; **Full frame** includes the whole photo. Edge detection works best against a plain contrasting background. **Level text** estimates skew from rows of ink within ±8°. The manual slider covers ±15°. The rotation uses a fixed canvas, so leave space for corners. Double-click the result to zoom and drag to inspect detail.

**Color** keeps hues. **Grayscale** removes color. **Document** uses local brightness to reduce paper shadows. **Black & white** applies an adaptive threshold; lower the ink threshold to retain lighter strokes. Reset or undo adjustments per page without changing the input.

Drag a page onto another position or use **Move up/down**. Double-click a thumbnail to edit. Removing a page clears its edits and text as well as its image. In **Text**, choose the Windows default or **List languages** to select a local recognition pack. Read one page or all pages. Later image edits flag existing text for review rather than deleting it. Text can be typed, corrected, copied or exported as UTF-8 with form-feed page breaks.

The PDF option fits each page onto A4 or Letter with automatic orientation, or converts processed pixels to physical size at your chosen DPI. Margins are in millimeters. PDFs contain JPEG page images, not an invisible OCR layer. PNG and JPEG exports number the selected pages from `001`. Existing outputs are never replaced.

## Shortcuts

| Keys | Action |
| --- | --- |
| Ctrl+O / Ctrl+S | Import photos / open Export |
| Space | Capture from the live preview |
| Page Up / Page Down | Previous / next page in Edit or Pages |
| 1–4, arrows | Select corner, then nudge by a pixel; hold Shift for ten |
| V / R | Toggle corners and result / rotate right |
| Ctrl+Z | Undo a page adjustment in Edit |
| Alt+Up / Alt+Down | Reorder in Pages |
| Delete | Confirm removal in Pages |
| Ctrl+B | Toggle sidebar |

## Privacy

No network service or camera access at startup. Camera enumeration and live capture are separate explicit actions. Capture uses Windows video frames only, never the microphone. Stop, capture, minimize, navigate away or close to release the camera. Windows OCR processes images locally. A cloud-managed location or clipboard can still sync through Windows. Source files are never modified. Pages, camera frames and recognized text stay in memory until you export or copy them. Files are staged in the chosen destination before publication. Appearance and the session lock live in `%LOCALAPPDATA%\Rusty\Scanner.WinUI`.

## Limitations

Windows 10/11 x64 or ARM64. Supports JPEG, PNG, BMP, WebP and the first image in a TIFF. HEIC/HEIF requires compatible Windows codecs. Imports honor supported orientation metadata. Maximum input: 80 MiB, 52 MP, 16,384 pixels per side and 256 MiB decoded, with a 32-pixel minimum edge. Working pages are scaled to at most 3,200 pixels on the long edge. A batch accepts up to 200 inputs; a document holds up to 48 pages or 120 MP, whichever comes first. The PDF image budget is 128 MiB.

Camera resolution follows the Windows shared color stream (up to 12 MP). Not all drivers expose one. This is not a TWAIN/WIA flatbed driver. Auto crop and leveling are estimates, not intent detection. OCR needs installed Windows recognition components and may be unavailable under some configurations. Handwriting and complex layouts can be inaccurate.

## Troubleshooting

Click the issue count to reopen details. For camera problems, check **Settings → Privacy & security → Camera**, including desktop app permission. Close other camera apps, reconnect and refresh. For unavailable HEIC support, import a JPEG copy. For failed OCR, check Windows language options, rotate the page upright, adjust contrast and try again. You can still type text or export images.

If the destination already contains a file of the same name, choose a new name or folder. Cancellation and some errors leave already completed images in place. A PDF is published only when complete. Export smaller batches or reduce JPEG quality if memory or output size is an issue.

## App updates

**App updates > Check for updates** compares this copy with the latest stable release on GitHub.
Turn on **Check automatically** for daily checks while the app is open and an in-app notice for each new version.
Checks are optional and off by default. They request only this app's public release address, never upload
your files or install anything. Check preferences and results are saved locally.

## Worksets and offline guide

Open **Worksets** from the sidebar or press **Ctrl+Alt+J**. Search page names,
saved worksets and the built-in guide. Press Enter to open the first matching page.
Choose **Build**, add pages in the order you use them, rearrange the steps and
save a named workset. Reopen it under **Saved** and choose a step to go there.
Press **Ctrl+Alt+J** again to pick up at the next step. A step changes the view;
it never automatically runs a command. Up to 24 worksets are stored locally in
`worksets.txt` alongside appearance settings.

To reuse inputs, drop them into the app first. **Attach last drop** adds up to
64 local paths to a draft. Saving records the paths in plain text, not the files
or unsaved changes. Review the list and use **Open inputs in this view** to send
it through the normal drop handler. Existing format and item limits still apply.
Removing a workset never removes source files.

From Hub or a shortcut, `Scanner.exe --handoff "C:\Example\Page.jpg"` uses the same import flow as a drop. Import up to 48 page images from Hub. The document size and pixel limits still apply.

## WinUI 3 and local builds

The Windows downloads use WinUI 3 and a local Rust engine. Settings and
Worksets live in `%LOCALAPPDATA%\Rusty\Scanner.WinUI`, separate from the classic app.

For a framework-dependent build, use the .NET 10 SDK, Windows App Runtime 2, stable Rust
for MSVC, Visual C++ tools and the Windows SDK:

```powershell
dotnet build .\winui\RustyScanner.csproj -c Release -r win-x64 -p:Platform=x64
cargo test --locked --release --manifest-path .\winui\engine\Cargo.toml
```

Open `Scanner.exe` in the build output. Keep `rusty-scanner-engine.exe` and
the other output files beside it. Press **Ctrl+Alt+J** for Worksets and help.

For a self-contained build, run `.\release.ps1` from the repository root.
It checks the Rust engine, publishes the WinUI project and verifies the ZIP
under `dist`. The root Cargo project also contains the classic interface.
GitHub Actions builds x64 and ARM64, checks the installers against the ZIPs,
and publishes both formats and checksums only for the PR merge at the tip of `main`.

## Build

Use stable Rust for MSVC, Visual Studio C++ build tools and the Windows SDK. Run `cargo test --locked` and `cargo clippy --locked --all-targets -- -D warnings`. Run `.\release.ps1 -Architecture x64` or `.\release.ps1 -Architecture arm64` with the corresponding Rust target and MSVC libraries. The Rust engine uses the static CRT.

### Build the Windows installer

From the repository root in PowerShell 7.3 or later, with the .NET 10 SDK:

```powershell
.\release.ps1 -Architecture x64
.\installer\build.ps1 -Architecture x64
```

Use `arm64` in both commands for Windows on Arm. The installer script restores WiX 5.0.2
in a temporary folder and checks every installed file against the ZIP before writing
the MSI to `dist`.
