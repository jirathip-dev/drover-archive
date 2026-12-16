# fleet.toml: explore tool pins (#3015)

`[explore]` pins the two tools a nightly exploration runs (docs/architecture/explore/adr.md): Bombadil and the
chrome-headless-shell it drives. Each pin is the release, where the main host downloads it, and the sha256 of that
download. A tool that is unpinned, not installed or not its pinned sha256 explores nothing.

```toml
[explore.bombadil]
version = "0.8.1"            # the release the adapter speaks; any other is refused
url = "https://github.com/antithesishq/bombadil/releases/download/v0.8.1/bombadil-aarch64-darwin"
sha256 = "9ecba2e924612e403701975580e1f61b4cae1e2c1521aaa3a4d65c2ffda78d89"   # of the download

[explore.chrome]
version = "159.0.8154.107"
url = "https://storage.googleapis.com/chrome-for-testing-public/159.0.8154.107/mac-arm64/chrome-headless-shell-mac-arm64.zip"
sha256 = "9a9c2cff56c9ffc05461394b616f8783e4fa78fafc8b25a719f73230589dcc89"   # of the zip
```

A url is `https://`; a sha256 is 64 lowercase hex digits; a bad value fails the config load.

## Install

Only the owner installs the tools, through a run card:

- `drover explore <fleet> install` checks the installed tools against the pins. When one is missing, it posts a run
  card in the fleet's desk thread whose command is that same line. A second call while the card is open says so and
  posts nothing.
- Approved, the card runs the line: each missing tool is downloaded over https, checked against its sha256 and
  unpacked into `explore-tools/<tool>-<version>/` beside the state folder. A download off its sha256 installs nothing.
  Run outside its approved card, the command never downloads.
- `drover explore <fleet> run` and `replay` check the tools first. A missing or mismatched tool prints why, logs
  `explore-tool-missing` (passive) and posts the install card, once per set of pins, and runs nothing (exit 2).
