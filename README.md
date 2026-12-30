<p align="center">
  <img src="packaging/icons/duckify.svg" width="96" alt="">
</p>

<h1 align="center">Duckify</h1>

<p align="center">
  <b>Music that stays out of your way.</b><br>
  A native desktop Spotify client for macOS and Windows, written in Rust with a GPUI interface.
</p>

<p align="center">
  <a href="https://duckify.dev/download.html"><b>Download</b></a> ·
  <a href="https://duckify.dev">Website</a> ·
  <a href="https://github.com/duckify-dev/duckify/releases">All releases</a>
</p>

![Duckify's home screen with the song that is playing and the queue](.github/assets/home.webp)

[![Desktop release](https://github.com/duckify-dev/duckify/actions/workflows/desktop-release.yml/badge.svg)](https://github.com/duckify-dev/duckify/actions/workflows/desktop-release.yml)

Music plays directly on your computer, through the built-in player or Spotify Soloist. You need Spotify Premium and your own free Spotify API key.

## Features

- **Your library:** playlists, liked songs, albums and artists, with search. Create, rename and reorder playlists, and group them in folders.
- **Two players:** the built-in one works right away. [Spotify Soloist](https://developer.spotify.com/documentation/soloist), Spotify's official player, adds lossless if your account has it.
- **Queue:** drag songs to reorder them, start a radio from a song, or let smart shuffle suggest similar ones.
- **Sound:** an equalizer with your own profiles, and crossfade that can pick the moment and length for each pair of songs. With Soloist there is no crossfade, and the equalizer works only on macOS 14.2 or later.
- **Lyrics** that follow the song, from the open database [LRCLIB](https://lrclib.net). Click a line to jump to it.
- **[ListenBrainz](https://listenbrainz.org):** record the songs you play on your public profile, free of charge. Off until you connect an account in Settings.
- **Spotify Connect:** see your other devices, move the music to them and control them.
- **In the background:** a mini player, media keys, a menu bar or tray icon and a sleep timer.
- **Your look:** light and dark, with a color from the album cover or one of six palettes.

## Your own Spotify API key

Spotify lets only a few people share one API key, so everyone creates their own. It is free, and Duckify guides you through it after the first login. You need Spotify Premium.

1. Open the [Spotify dashboard](https://developer.spotify.com/dashboard) and log in with the same account as in Duckify.
2. Click **Create app**. Enter any name and description, and `http://127.0.0.1:8898/login` under **Redirect URIs**.
3. Accept the terms and click **Save**.
4. Copy the **Client ID** and paste it into Duckify. You do not need the Client secret.

You can change the key later in Settings, under Account. The key for Spotify Soloist is a different one.

## Known limitations

When your music plays on another device, such as a phone:

- Changing shuffle, turning on repeat one, or removing or moving a song in Duckify does not change the queue that the device already has.
- After Duckify restarts with shuffle on, the order on the device and in Duckify can differ.
- If the device disconnects in the middle of a song, Duckify does not continue from where the device stopped.
- After Duckify restarts, songs you heard on the device no longer count when shuffle avoids recent songs.

## Build from source

With a stable [Rust](https://rustup.rs) toolchain, on macOS or Windows:

```sh
cargo run --release            # the app
cargo run --release -- --demo  # made-up songs, no Spotify account needed
```

[ARCHITECTURE.md](ARCHITECTURE.md) and [MODULES.md](MODULES.md) describe how the code is organized.

## Bugs and ideas

[Open an issue](https://github.com/duckify-dev/duckify/issues/new/choose). There is a form for each.

## License

Duckify  Copyright (C) 2026  Nikola Nedeljkovic

Duckify is free software under the [GNU General Public License, version 3](LICENSE). You may use, change and share it. If you share a changed version, you have to share its source code under the same license.

Every package also has the licenses of the libraries that Duckify is built from. On Windows they are next to `Duckify.exe`; on macOS, right-click Duckify, choose **Show Package Contents** and open `Contents/Resources`.

Spotify Soloist is a separate program by Spotify and is not covered by this license. Duckify downloads it from Spotify when you turn it on. The Spotify name and logo are trademarks of Spotify AB. Duckify is not affiliated with, endorsed by or sponsored by Spotify.
