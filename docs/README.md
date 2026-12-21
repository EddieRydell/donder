# Donder documentation

## Make a show

- [Create your first LED show](first_show.md) takes two pixels from a new project to playback.
- [Fixture authoring](fixture_authoring.md) covers shapes, groups, placement and patching.
- [Sequencing](sequencing.md) covers musical timing, automation, layer graphs, CLI rendering and attached edits.
- [Live input](live_input.md) maps keyboard, MIDI and OSC controls to a console.
- [ESP32 controllers](esp32_loading.md) explains setup, discovery, synchronization and wiring.
- [Profile import](profile_import.md) describes xLights and Vixen setup import. [Vixen effects](vixen_effects.md) covers timed sequences and effect settings.

## Edit documents and scripts

- [Project language](project_language.md) explains data declarations, ownership, imports and saving.
- [Write an effect](effect_tutorial.md) introduces scripts through an example.
- [Effect language](effect_language.md) covers effects, operators, types and evaluation. The [builtin reference](effect_builtins.md) lists functions and examples.
- [Output selection](output_selection.md) explains how controller-specific shows preserve spatial effects.

## Develop Donder

- [Architecture](architecture.md) maps the authoring, compilation and playback code to its owners.
- [Development](development.md) lists prerequisites, build commands and dependency practices.
- [Testing and benchmarks](testing.md) covers verification. [Performance](performance.md) records measurements and their conditions.
- [Firmware](../firmware/esp32/README.md) describes the ESP toolchain, board variants and flashing.
- [Design contracts](spec/README.md) give the formal rules and acceptance cases. The [generated data schema](spec/schema.md) gives the field inventory.
