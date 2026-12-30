# Crates kept here

## symphonia-codec-aac

A copy of the crate of that name at 0.5.5, the AAC decoder of Symphonia
(github.com/pdeljanov/Symphonia, MPL-2.0), as published on crates.io. rodio
decodes with it. `Cargo.toml` names it under `[patch.crates-io]`.

It is here for one change, in `src/aac/mod.rs`: the published decoder refuses
a song with more than two channels (as 0.6.1 still does), and this one plays
those with 3, 5 and 6 (3.0, 5.0 and 5.1), each channel written to its place
in the order FLAC and Vorbis have, which is what `src/channels.rs` goes by.
Still refused: four channels, which in AAC are left, right, centre and back
centre and which sympHH would take for four corners; and 7.1, which encoders
describe with a program config element that the decoder does not read. Every
line of ours is marked `// sympHH:`. The files stay under the MPL, as their
headers say.

The untouched crate and the change to it are separate commits in the history
of github.com/symphh-rs/symphh-player, where this folder came from:
`git log -p -- vendor/symphonia-codec-aac` there shows only what was changed.

It is checked by the tests in `src/player.rs` named for AAC, on the short
songs in `src/testdata`, which come from two encoders (ffmpeg's and
Fraunhofer's) and in two wrappings (M4A and raw AAC).

A patch counts only in the package being built. A program that uses the
engine names this folder in its own `[patch.crates-io]` (see the README at
the top of this repository).

When rodio moves to another Symphonia: see whether that decoder plays more
than two channels by itself. If it does, and in the same order, this folder
and its line in `Cargo.toml` can go; if not, copy the new version here and
put the marked lines back.
