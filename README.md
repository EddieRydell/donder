# Donder

Donder is a light show editor. Lay out fixtures, patch them to controllers and
arrange effects on a timeline. Press Play to see the show in Preview. You can
also perform live with a keyboard, MIDI controller or OSC sender.

![A house show open in the sequence editor](docs/images/sequence_editor.png)

## Try a show

Donder is in development. Project and controller formats can change between
builds without migrations. Keep a copy of projects you care about.

To build the desktop app from source, install the Rust toolchain specified in
[`rust-toolchain.toml`](rust-toolchain.toml), the Node.js and pnpm versions in
[`package.json`](package.json) and the [Tauri system prerequisites](https://tauri.app/start/prerequisites/).
From the repository root, run

```sh
pnpm install
pnpm tauri dev
```

Open [the Starter project](examples/starter/project.data.donder), choose
`layer_test` and open Preview. Leave live output off to try the sequence
without sending anything to controllers. To build your own layout, follow
[Create your first LED show](docs/first_show.md).

![Preview playing a house show](docs/images/preview.png)

## Build and perform

- **Place and patch lights.** Draw a fixture, reuse it in a layout, group
  instances and route sections to different outputs. You can also
  [import a setup from xLights or Vixen](docs/profile_import.md).
- **Arrange a sequence.** Put clips on layers, use beat marks to restart
  pulses and draw curves to automate parameters. Connect layers to operators
  such as dim, blur and bloom in the [composition graph](docs/project_language.md#sequences).
- **Play live.** A [console](docs/live_input.md) maps presses, releases and
  continuous controls to actions. Trigger a chase, tap the beat or fade a layer.
- **Choose an output.** Stream E1.31 or Art-Net, export FSEQ for FPP, or
  send a compiled show to [classic ESP32 controllers](docs/esp32_loading.md).
  Each Donder controller drives up to four RGB outputs of 200 pixels each.
  Its compiled show and playback workspace must fit together in 64 KiB.

## Edit what you see

Start with the bundled effects and operators. Each effect computes the color
of a pixel from inputs such as time, position and a gradient. An operator can
also sample the light from other layers. Open the scripts to see how they
work, or follow [Write an effect](docs/effect_tutorial.md) to make your own.

![An effect written in the Donder language](docs/images/effect_code.png)

[Project documents](docs/project_language.md) are plain text. You can edit
fixtures, layouts, controllers and sequences in the GUI or in their
`.data.donder` files. Saving prints changed data in a consistent format.
Donder preserves script text, including comments. Run `donder lsp` to use
the language server in an editor that supports LSP over standard input and output.

## Use the command line

Run these examples from the repository root. They read the project on disk.
The last two write a Preview still and an FSEQ file under `target/`.

```sh
cargo run -p donder-cli --bin donder -- --path examples/starter check
cargo run -p donder-cli --bin donder -- --path examples/starter render layer_test --at 1s
cargo run -p donder-cli --bin donder -- --path examples/starter preview layer_test --at 59s -o target/frame.png
cargo run -p donder-cli --bin donder -- --path examples/starter export-fseq layer_test target/show.fseq --step-ms 10
```

To work with unsaved edits in a running desktop window, use `donder sessions`
and explicitly select that window with `--attach`. The [sequencing guide](docs/sequencing.md)
shows how to inspect a selection, apply edits and export short videos.

## Learn more

- [Documentation](docs/README.md) and [fixture authoring](docs/fixture_authoring.md)
- [Architecture](docs/architecture.md) and [performance](docs/performance.md)
- [Development setup and checks](docs/development.md)
- [MIT license](LICENSE)
