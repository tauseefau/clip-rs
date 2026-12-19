# Contributing to Kinemara

Thanks for helping. Kinemara is a free, local screen recorder and video editor, and every fix,
idea and translation makes it better for everyone.

## Ways to help

- **Report a bug or suggest a feature:** open an [issue](https://github.com/tauseefau/kinemara/issues/new/choose).
- **Ask a question or share an idea:** use [Discussions](https://github.com/tauseefau/kinemara/discussions).
- **Fix or build something:** pick an issue labelled
  [good first issue](https://github.com/tauseefau/kinemara/labels/good%20first%20issue) and say you're on it.
- **Support the project:** [♥ Support Kinemara](https://buy.stripe.com/cNi14n2ARaWrgnR0t77EQ01).

## Your first pull request

1. **Fork** the repo with the Fork button at the top right of GitHub.
2. Clone your fork and make a branch:
   ```bash
   git clone https://github.com/<you>/kinemara.git
   cd kinemara
   git checkout -b fix-short-description
   ```
3. Install [Rust](https://rustup.rs) and FFmpeg (on Windows, the release zip includes FFmpeg; see the README).
4. Build, run and test:
   ```bash
   cargo run -- --port 3000      # opens Kinemara at http://127.0.0.1:3000
   cargo test                    # must pass before you open a pull request
   ```
5. Commit with a clear message (`fix: stitch order resets after delete`), push to your fork, and open a
   **pull request** against `main`. Fill in the short checklist.

The maintainer reviews every pull request before it is merged. Small, focused changes are reviewed fastest.

## How the code is laid out

- `src/` is the Rust server (axum): recordings, rendering with FFmpeg, AI, captions and Create.
- `public/` holds the pages (plain HTML, CSS and JavaScript, no build step). They are embedded in the
  binary, so rebuild after changing them.
- `packaging/` and `scripts/` build the Windows installer and Linux release.

## Ground rules

- Keep Kinemara local-first: nothing leaves the user's computer unless they choose a cloud AI provider.
- Never commit API keys, tokens or personal data. Tests must not need real keys or network access.
- Add or update a test for new behaviour in `src/`.
- Be kind. Everyone here is volunteering their time.

## Licence

By contributing, you agree that your contribution is released under the [MIT Licence](LICENSE),
the same as the rest of Kinemara.
