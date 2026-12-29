[![Desktop release](https://github.com/duckify-dev/duckify/actions/workflows/desktop-release.yml/badge.svg)](https://github.com/duckify-dev/duckify/actions/workflows/desktop-release.yml)

# Duckify

A native desktop Spotify client for macOS and Windows, written in Rust with a GPUI interface. Music plays directly on your computer, through the built-in player or Spotify Soloist.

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
