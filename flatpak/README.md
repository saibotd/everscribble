# Flathub Packaging & Submission

App ID: **`io.github.saibotd.Everscribble`**

## Files

- `io.github.saibotd.Everscribble.yml` — Flathub submission manifest (builds from a tagged GitHub release tarball + offline `cargo-sources.json`).
- `io.github.saibotd.Everscribble.local.yml` — Local test manifest (builds directly from this working tree).
- `cargo-sources.json` — Offline vendored Cargo crate sources generated from `Cargo.lock`.
- `flathub.json` — Flathub build architecture config (`x86_64`, `aarch64`).
- `update-cargo-sources.py` — Regenerates `cargo-sources.json` from `Cargo.lock` whenever dependencies change (`python3 flatpak/update-cargo-sources.py`).

## 1. Test Locally with `org.flatpak.Builder`

Install the Flatpak builder, GNOME 51 SDK, and Rust extension once:

```bash
flatpak install -y flathub \
  org.flatpak.Builder \
  org.gnome.Platform//51 \
  org.gnome.Sdk//51 \
  org.freedesktop.Sdk.Extension.rust-stable//26.08
```

Build and install locally from this checkout:

```bash
flatpak run --command=flathub-build org.flatpak.Builder --install \
  flatpak/io.github.saibotd.Everscribble.local.yml
flatpak run io.github.saibotd.Everscribble
```

## 2. Lint Before Submitting to Flathub

After tagging a release on GitHub, compute its tarball SHA-256 and update `sha256:` in `flatpak/io.github.saibotd.Everscribble.yml`:

```bash
curl -sSL https://github.com/saibotd/everscribble/archive/refs/tags/v0.1.1.tar.gz | sha256sum
```

Build from the release manifest and run Flathub's official linter:

```bash
flatpak run --command=flatpak-builder-lint org.flatpak.Builder manifest \
  flatpak/io.github.saibotd.Everscribble.yml

flatpak run --command=flathub-build org.flatpak.Builder \
  flatpak/io.github.saibotd.Everscribble.yml

flatpak run --command=flatpak-builder-lint org.flatpak.Builder repo repo/
```

## 3. Submit to Flathub

1. Fork [flathub/flathub](https://github.com/flathub/flathub) on GitHub (uncheck *"Copy the master branch only"* so the `new-pr` branch is included).
2. Create a branch from `new-pr`:
   ```bash
   git checkout -b io.github.saibotd.Everscribble origin/new-pr
   ```
3. Copy these 3 files into the root of that branch:
   - `flatpak/io.github.saibotd.Everscribble.yml`
   - `flatpak/cargo-sources.json`
   - `flatpak/flathub.json`
4. Commit, push, and open a Pull Request against `flathub/flathub`'s **`new-pr`** branch (following https://docs.flathub.org/docs/for-app-authors/submission).
5. Once merged, sign into https://flathub.org with your GitHub account (`saibotd`) to verify ownership of `io.github.saibotd.Everscribble`.
