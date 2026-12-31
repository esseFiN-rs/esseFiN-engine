# esseFiN-engine

The engine of [esseFiN](https://github.com/esseFiN-rs/esseFiN-desktop), a
Jellyfin client: servers, sign-in, the home page's rows, cards, pictures,
texts and the player, with no window. It is built on
[symphh-engine](https://github.com/symphh-rs/symphh-engine), the engine of
sympHH.

It is not affiliated with Jellyfin.

## Using it

```toml
[dependencies]
essefin-engine = { git = "https://github.com/esseFiN-rs/esseFiN-engine", rev = "..." }
```

A program also has to name the two entries under `[patch.crates-io]` in this
repository's `Cargo.toml`, since a patch counts only in the package that is
being built. Before anything else it calls `essefin_engine::program::set_up`
with its name and folders; without that, sympHH's folders are used.

## The player

`video::player::Player` belongs to a session. It has a thread of its own for
mpv, the queue and everything that is decided; its handle can be used from any
thread, and nothing it does waits. A program reads three channels (`watch`,
`position`, `events`) and draws the video with a `Screen`, made on its drawing
thread with an OpenGL context. libmpv is loaded when the player starts; without
it `PlayerState::missing` says why.

## The branches

`main` is the engine. `symphh-engine` is a copy of that project with one change
it does not have yet (a program can name its own part of the keychain); `main`
takes it from there by commit. It goes away once the change is in symphh-engine
itself.

## Testing

    cargo test --workspace

The player's tests run a real libmpv without window and sound, and are skipped
where there is none.

`crates/fake-server` is a pretend Jellyfin server, for the tests and for trying
a program without a real one. It listens on this computer only:

    cargo run -p fake-server

## Licence

GPL-3.0-only. From others, and under version 2 or later of the same licence, are the
texts in `strings` (jellyfin-web), the settings and key tables of jellyfin-desktop and
the descriptions of mpv's options in `resources/mpv-docs.json` (mpv's manual). The
typefaces Noto Sans and Noto Sans JP are under the
[SIL Open Font License](resources/fonts/OFL.txt).
