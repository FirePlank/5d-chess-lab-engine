# 5D Chess Lab Engine

Analyse on [5D Chess Lab](https://fireplank.github.io/5d-chess-lab/) with the
[Kairos](https://github.com/FirePlank/5d-chess-engine) engine running on your own computer.

The analysis board normally runs Kairos inside the browser, which limits it to WebAssembly and
part of your processor. This app runs Kairos natively, with every core, more memory and your
CPU's own vector instructions, and the analysis board uses it in place of the browser engine.
It works on the Broadcast panel too, so a stream can show deeper analysis.

![The app while the analysis board is using it](docs/app.png)

## Install

Download the file for your system from the
[latest release](https://github.com/FirePlank/5d-chess-lab-engine/releases/latest):

| System | File |
| --- | --- |
| Windows 10 or 11 | `..._x64-setup.exe` |
| macOS, Apple silicon | `..._aarch64.dmg` |
| macOS, Intel | `..._x64.dmg` |
| Linux | `..._amd64.AppImage` or `..._amd64.deb` |

You don't need Rust or any other tools. On first start the app downloads the Kairos build that
suits your processor.

The app is not code-signed yet, so your system may warn the first time you open it:

- **Windows:** if SmartScreen says it protected your PC, click **More info**, then **Run anyway**.
- **macOS:** right-click the app in Applications, choose **Open**, then **Open** again.
- **Linux:** make the AppImage executable (`chmod +x`) and run it.

## Use it

1. Open the app and click **Connect to 5D Chess Lab**. Your browser opens the analysis board and
   asks to add the engine.
2. Click **Add engine**. The engine panel now shows **Kairos** with a green **Native** badge.
3. Analyse as usual. To switch back to the browser engine, open the engine settings (the gear)
   and choose **Kairos in the browser** under *Engine*.

![The analysis board using the desktop engine](docs/analysis-board.png)

Games against Kairos use the app too. In the game options, **Desktop engine** (next to
*Opening book*) is on once you have paired, and Kairos's name shows the **Native** tag during
the game. If the app is closed, the browser engine plays instead. While Kairos plays you, the
app shows only that it is thinking, not its line.

Closing the window keeps the app running in the system tray, where the engine stays available.
Click the tray icon to open the window again, or right-click it to quit. Turn on **Start when I
sign in** under *More* and you won't need to open the app again.

To use the engine from another computer, for example a streaming PC, click **copy the link** in
the app and open that link on the other computer. Treat the link like a password: anyone with
it can use your engine. **Disconnect** under *More* makes old links stop working.

## Updates

The app checks for new versions of itself and of Kairos when it starts and every few hours. When
there is one, a bar at the top of the window offers it, and if the window is hidden you get a
notification. Kairos updates are a single download; app updates install and restart the app.

## Settings

| Setting | What it does |
| --- | --- |
| Threads | The most processor threads a page may use. The analysis board picks its own number up to this. |
| Memory | The most hash table memory a page may use. More helps long analyses. |
| Name | What the analysis board calls this engine. |
| Another engine | Run any engine that speaks 5DUCI instead of the downloaded Kairos. |

## Troubleshooting

**The analysis board says "Waiting for the desktop app".** The app is not running, or it is
offline. Open it from the tray or the Start menu. If its window says *Offline*, check your
internet connection; the app keeps trying.

**"Could not download Kairos".** The app could not reach GitHub. It tries again every half
minute; **Try again** retries at once.

**The engine stops at once on an older processor.** The app picks the AVX2 build when the
processor supports it and the compatible build otherwise. If you still see this, please
[open an issue](https://github.com/FirePlank/5d-chess-lab-engine/issues) with your processor
model.

## How it works

The app and the analysis board never connect to each other directly. Both join a Supabase
Realtime channel of 5D Chess Lab, named after a random secret the app creates. The page sends
the position to analyse, the app runs Kairos over 5DUCI and sends the engine's lines back a few
times a second. The protocol is described in
[5D Chess Lab's docs](https://github.com/FirePlank/5d-chess-lab/blob/main/docs/EXTERNAL_ENGINE.md),
so other programs can act as engines too.

## Building from source

You need [Rust](https://rustup.rs/), [Node.js](https://nodejs.org/) 20 or newer and the
[Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for your system.

```bash
npm install
npm run dev      # run the app
npm run build    # build installers into target/release/bundle
```

Set `FIVED_LAB_SITE` to pair with a local copy of the site, for example
`FIVED_LAB_SITE=http://localhost:8090/`.

To release, bump the version in `package.json` and `src-tauri/Cargo.toml`, then push a tag
`v<version>`. The release workflow builds and signs every platform and publishes the release.

## License

[GPL-3.0](LICENSE), like Kairos and 5D Chess Lab.
