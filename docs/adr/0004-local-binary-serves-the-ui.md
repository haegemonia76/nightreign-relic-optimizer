# One local Rust binary serves the web UI on localhost

A static web page cannot read the save or `regulation.bin` from disk, and Proton paths are awkward to pick by hand. A single Rust binary locates the save and install, reads them, optimises, and serves the UI on localhost. The phase 2 mod talks to the same local service. Monorepo layout: `core/` (parser, optimiser), the app binary, `mod/`.
