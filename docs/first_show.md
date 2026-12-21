# Create your first LED show

Create a project with **File > New Project**. Donder starts with an empty layout
in `layouts/layout.data.donder`, a sequence in `sequences/sequence.data.donder`
and no outputs. The root file `project.data.donder` imports both documents and
the editable effect and operator libraries. The project folder also includes
`AGENTS.md` and `SEQUENCING.md`. Open Layout, Outputs and the sequence from the
project overview.
Every open object has a description bar at the top for notes about it.

## Define and place pixels

Open Layout and right-click the fixture list. Choose **Add fixture > Create new fixture**
and enter **Pixel A**; Donder stores it as the name `pixel_a`, which the text
and references use. In the fixture editor, choose **Pixel** and click the canvas.
Its default diameter is 0.01 meters; edit its position and diameter as needed.

Close the fixture editor. Pixel A's definition has a file of its own, so add it
again through **Add fixture** and rename its new instance to **Pixel B**. Drag B on the layout canvas to place it.
Both instances share their shapes while retaining independent effect targets.
Right-click a fixture row and choose **Edit fixture** to edit its shapes later.
Fixtures contain ordered shapes; layout groups organize instances for effect
targeting. See [fixture authoring](fixture_authoring.md).

## Route the output

From the project overview, add an E1.31 controller. For a local practice receiver, set its
destination to 127.0.0.1, start universe 1, one universe and six channels.
Interface, sender and priority are under Advanced.

Open Outputs. Add an output from Pixel A to the controller at first channel
1, RGB encoding. Add Pixel B at channel 4. Each pixel uses three channels. Each
change applies as you make it; one that makes outputs overlap or run past the
controller's channels is refused at its field, with the fixtures and channels
named.

A controller's channels are counted across all its universes: with 510
channels per universe, channel 511 is the first channel of the second
universe, and an output may run on from one universe into the next.

RGBW uses four channels per pixel. Change encoding and color order on the
output; fixture geometry does not depend on that encoding. Partial outputs can
route sections of an instance to different channels or controllers.

## Add an effect

Open the sequence from the project overview. Right-click Pixel A's timeline row and add
Pulse. Set its start to 0 and duration to 60 seconds. Open preview and play:
A should light up while B stays dark. Playback does not require an audio file.

With the sequence editor open, press Space in either Donder or Preview to
play or stop. Text fields and menus keep their usual keys. Turn on
**Settings → Sequence → Preview → Focus on play** to bring Preview forward
when playback starts. If Preview still has focus when you pause, stop, or
reach the end, focus returns to the editor.

Save All, close, and reopen the project. Definitions, placements, routes, and
effects persist. GUI edits support undo and redo.

## Use a controller

Use Preview to check your work before enabling live output. The antenna
button in the toolbar switches live output for the open project. It starts
off when you launch the editor or switch projects. Enable it only when the
configured receivers should follow playback.

For live E1.31 output, configure the real receiver's address, universe, channels,
and pixel order, then enable live output and play. The controller's channel test sends a
chosen raw channel value for ten seconds and blackouts on stop or expiry. This
test bypasses the outputs and does not edit the project.

For a supported ESP32 flashed with the Donder firmware, join the
controller's `Donder-XXXX` Wi-Fi network (password `12345678`), and add a
**Donder controller** to the project. Turn on live output, then press Play: the controller plays the
sequence in sync with the audio. A controller that is
off the network or fails is listed as failed in the live-output status and the
rest still play. See [controller setup](esp32_loading.md#set-up-a-controller).

From here, the composition graph, operators and automation clips are described
in [project language](project_language.md#sequences), and writing your own effects
in [effect language](effect_language.md).
