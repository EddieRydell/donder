# Compiling a show for selected outputs

The same sequence or console can play on a desktop and on controllers that
each drive only part of the layout. For every selected port, the packed bytes
must agree with the corresponding port of a complete evaluation at the same
time and with the same inputs. Selecting fewer ports can reduce the required
image and workspace. How much it saves depends on which pixels the effect
and operator graph needs.

## Choose outputs

The [model](../crates/donder-model/src/program/output.rs) resolves three
forms of selection.

| Selection | Result |
| --- | --- |
| All | All output streams and all logical pixels, including unpatched pixels for Preview |
| Controllers | All streams of each named controller |
| Ports | Only the named streams |

E1.31 and Art-Net controllers each have one stream spanning their
universes. Each Donder output has its own stream. Explicit lists preserve
the order of first occurrence and ignore duplicates. An empty list keeps
no pixels or outputs. Unknown controllers and ports are errors. An unused
valid stream still has its configured length and contains zeros.
The ESP32 host requests ports in physical output order.

## What gets retained

Imagine a strip split in half between two controllers. The second controller
needs the second half of the strip in its output. If the last operator reads
the previous pixel, the first pixel of that half still needs a sample from
the other controller's half. A scan can reach all the way to the fixture's
first pixel. No controller has to request these values over the network.

The model keeps the original layout and target identities in the program.
Starting with the selected routes, the [compiler](../crates/donder-compiler/src/projection.rs)
includes upstream dependencies. It can keep a whole fixture for neighbor
reads or fixture scans, all members for a target reduction, or the full
layout for a layout-wide operation. Unpatched pixels can therefore contribute
to the result without consuming any output channels.

Storage addresses can become dense. A script still sees the original
`pixel.index`, `pixel.fraction`, target count, coordinates and group membership.
Changing an output selection preserves the positions of marks, curve samples
and gradient stops. Routes still use their selected stream, channel offset,
wiring order and encoding.

A disabled layer supplies black. An operator downstream of an empty or
disabled layer may still produce light. Input events also retain their
meaning when only some of a console's clips affect visible pixels.

## Measurement and checks

Starter has 30 instances of 113 pixels. Compare the first 113 pixels with
the complete 3,390-pixel raster and compare their routed bytes. Include
splits, reversals, spatial dependencies and empty selections in regression
checks. The [acceptance contract](spec/acceptance.md) describes comparisons.
For controller capacity and physical limits see [ESP32 controllers](esp32_loading.md#capacity-and-validation).
