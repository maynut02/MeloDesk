# Third-Party Notices

MeloDesk incorporates and redistributes the following third-party open-source software, fonts, and icon assets. Each component remains subject to its respective copyright and license terms listed below.

For the complete transitive dependency graph, see `package.json`, `package-lock.json`, `src-tauri/Cargo.toml`, and `src-tauri/Cargo.lock`.

---

## 1. Pretendard and Pretendard JP (`pretendard`, `pretendard-jp` 1.3.9)

- **Upstream**: https://github.com/orioncactus/pretendard
- **License**: SIL Open Font License 1.1 (OFL-1.1)
- **Usage**: Bundled font software across the MeloDesk UI windows (`index.html`, `mini.html`, `mini-queue.html`, `tray.html`).

Copyright notices and shared license text from `pretendard/dist/LICENSE.txt` and `pretendard-jp/dist/LICENSE.txt`:

```text
Copyright (c) 2021, Kil Hyung-jin (https://github.com/orioncactus/pretendard),
with Reserved Font Name Pretendard.

Copyright (c) 2021, Kil Hyung-jin (https://github.com/orioncactus/pretendard),
with Reserved Font Name Pretendard JP.

This Font Software is licensed under the SIL Open Font License, Version 1.1.
This license is copied below, and is also available with a FAQ at:
https://scripts.sil.org/OFL


-----------------------------------------------------------
SIL OPEN FONT LICENSE Version 1.1 - 26 February 2007
-----------------------------------------------------------

PREAMBLE
The goals of the Open Font License (OFL) are to stimulate worldwide
development of collaborative font projects, to support the font creation
efforts of academic and linguistic communities, and to provide a free and
open framework in which fonts may be shared and improved in partnership
with others.

The OFL allows the licensed fonts to be used, studied, modified and
redistributed freely as long as they are not sold by themselves. The
fonts, including any derivative works, can be bundled, embedded,
redistributed and/or sold with any software provided that any reserved
names are not used by derivative works. The fonts and derivatives,
however, cannot be released under any other type of license. The
requirement for fonts to remain under this license does not apply
to any document created using the fonts or their derivatives.

DEFINITIONS
"Font Software" refers to the set of files released by the Copyright
Holder(s) under this license and clearly marked as such. This may
include source files, build scripts and documentation.

"Reserved Font Name" refers to any names specified as such after the
copyright statement(s).

"Original Version" refers to the collection of Font Software components as
distributed by the Copyright Holder(s).

"Modified Version" refers to any derivative made by adding to, deleting,
or substituting -- in part or in whole -- any of the components of the
Original Version, by changing formats or by porting the Font Software to a
new environment.

"Author" refers to any designer, engineer, programmer, technical
writer or other person who contributed to the Font Software.

PERMISSION & CONDITIONS
Permission is hereby granted, free of charge, to any person obtaining
a copy of the Font Software, to use, study, copy, merge, embed, modify,
redistribute, and sell modified and unmodified copies of the Font
Software, subject to the following conditions:

1) Neither the Font Software nor any of its individual components,
in Original or Modified Versions, may be sold by itself.

2) Original or Modified Versions of the Font Software may be bundled,
redistributed and/or sold with any software, provided that each copy
contains the above copyright notice and this license. These can be
included either as stand-alone text files, human-readable headers or
in the appropriate machine-readable metadata fields within text or
binary files as long as those fields can be easily viewed by the user.

3) No Modified Version of the Font Software may use the Reserved Font
Name(s) unless explicit written permission is granted by the corresponding
Copyright Holder. This restriction only applies to the primary font name as
presented to the users.

4) The name(s) of the Copyright Holder(s) or the Author(s) of the Font
Software shall not be used to promote, endorse or advertise any
Modified Version, except to acknowledge the contribution(s) of the
Copyright Holder(s) and the Author(s) or with their explicit written
permission.

5) The Font Software, modified or unmodified, in part or in whole,
must be distributed entirely under this license, and must not be
distributed under any other license. The requirement for fonts to
remain under this license does not apply to any document created
using the Font Software.

TERMINATION
This license becomes null and void if any of the above conditions are
not met.

DISCLAIMER
THE FONT SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO ANY WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT
OF COPYRIGHT, PATENT, TRADEMARK, OR OTHER RIGHT. IN NO EVENT SHALL THE
COPYRIGHT HOLDER BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY,
INCLUDING ANY GENERAL, SPECIAL, INDIRECT, INCIDENTAL, OR CONSEQUENTIAL
DAMAGES, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
FROM, OUT OF THE USE OR INABILITY TO USE THE FONT SOFTWARE OR FROM
OTHER DEALINGS IN THE FONT SOFTWARE.
```

---

## 2. Symphonia (`symphonia` 0.5.x)

- **Upstream**: https://github.com/pdeljanov/Symphonia (crates.io: https://crates.io/crates/symphonia)
- **Authors**: Philip Deljanov and Symphonia contributors
- **License**: Mozilla Public License 2.0 (MPL-2.0) — https://mozilla.org/MPL/2.0/
- **Usage**: Pure Rust media demuxing and audio decoding library (`symphonia`, `symphonia-core`, and codec/format sub-crates). MeloDesk links to unmodified upstream Symphonia crates without modifying any MPL-2.0-covered source files. The full upstream source code corresponding to the linked version is publicly available at https://github.com/pdeljanov/Symphonia and https://crates.io/crates/symphonia.

---

## 3. opus-pure (`opus-pure` 0.2.x)

- **Upstream**: https://github.com/stephenberry/opus-pure
- **License**: BSD-3-Clause
- **Usage**: Pure Rust Opus audio decoder integrated into MeloDesk's native audio engine.

```text
Copyright 2026 Stephen Berry

Copyright 2026 restsend.com

Copyright 2001-2023 Xiph.Org, Skype Limited, Octasic,
                    Jean-Marc Valin, Timothy B. Terriberry,
                    CSIRO, Gregory Maxwell, Mark Borgerding,
                    Erik de Castro Lopo, Mozilla, Amazon

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions
are met:

- Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.

- Redistributions in binary form must reproduce the above copyright
notice, this list of conditions and the following disclaimer in the
documentation and/or other materials provided with the distribution.

- Neither the name of Internet Society, IETF or IETF Trust, nor the
names of specific contributors, may be used to endorse or promote
products derived from this software without specific prior written
permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
``AS IS'' AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER
OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL,
EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO,
PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR
PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF
LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING
NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

Opus is subject to the royalty-free patent licenses which are
specified at:

Xiph.Org Foundation:
https://datatracker.ietf.org/ipr/1524/

Microsoft Corporation:
https://datatracker.ietf.org/ipr/1914/

Broadcom Corporation:
https://datatracker.ietf.org/ipr/1526/
```

---

## 4. UI8 / IconMCP Icons

- **Source**: IconMCP (https://iconmcp.com)
- **License**: MIT License
- **Usage**: Selected SVG UI icons embedded in `src/components/iconsCore.tsx` and `src/components/iconsApp.tsx` (with shared SVG primitives in `src/components/iconsBase.tsx` and attribution notes in `src/components/icons.tsx`).

```text
MIT License

Copyright (c) 2026 UI8

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

---

## 5. QuickJS / QuickJS-NG & `rquickjs` (`rquickjs` 0.14.x / `rquickjs-sys`)

- **Upstream**: https://github.com/DelSkayn/rquickjs and https://github.com/quickjs-ng/quickjs
- **License**: MIT License
- **Usage**: Embedded sandboxed JavaScript runtime used exclusively to evaluate YouTube player stream decipher functions.

```text
MIT License

rquickjs:
Copyright (c) 2020 Mees Delzenne
Copyright (c) 2025 Rquickjs Contributors

QuickJS / QuickJS-NG (bundled via rquickjs-sys):
Copyright (c) 2017-2026 Fabrice Bellard
Copyright (c) 2017-2024 Charlie Gordon
Copyright (c) 2023-2026 Ben Noordhuis
Copyright (c) 2023-2026 Saúl Ibarra Corretgé

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

---

## 6. Core Open-Source Dependencies

| Component | License | Copyright / Attribution | Upstream |
| --- | --- | --- | --- |
| **Tauri** (`tauri`, `tauri-plugin-single-instance`, `@tauri-apps/api`) | Apache-2.0 OR MIT | Copyright (c) 2017 - Present Tauri Apps Contributors | https://github.com/tauri-apps/tauri |
| **React & React DOM** (`react`, `react-dom`) | MIT | Copyright (c) Meta Platforms, Inc. and affiliates. | https://github.com/facebook/react |
| **rustls** (`rustls`, `rustls-webpki`) | Apache-2.0 OR ISC OR MIT | Copyright (c) 2016 Joseph Birr-Pixton | https://github.com/rustls/rustls |
| **ring** (`ring`, TLS crypto provider for `rustls`) | Apache-2.0 / ISC / OpenSSL-derived (BoringSSL) | Copyright (c) Brian Smith, BoringSSL/OpenSSL authors | https://github.com/briansmith/ring |
| **reqwest** (`reqwest`) | MIT OR Apache-2.0 | Copyright (c) 2016-2025 Sean McArthur | https://github.com/seanmonstar/reqwest |
| **Tokio** (`tokio`) | MIT | Copyright (c) Tokio Contributors | https://github.com/tokio-rs/tokio |
| **rusqlite & bundled SQLite** (`rusqlite`, `libsqlite3-sys`) | MIT (`rusqlite`) + Public Domain (SQLite) | Copyright (c) 2014-2021 The rusqlite developers; SQLite is in the public domain | https://github.com/rusqlite/rusqlite |
| **cpal** (`cpal`) | Apache-2.0 | CPAL contributors | https://github.com/rustaudio/cpal |
| **rtrb** (`rtrb`) | MIT OR Apache-2.0 | Matthias Geier and contributors | https://github.com/mgeier/rtrb |
| **RustCrypto** (`chacha20poly1305`, `sha1`, `sha2`, `hkdf`) | MIT OR Apache-2.0 | RustCrypto Developers | https://github.com/RustCrypto |
| **Serde** (`serde`, `serde_json`) | MIT OR Apache-2.0 | Serde contributors | https://github.com/serde-rs/serde |
| **Windows Rust bindings** (`windows`, `windows-core`, `windows-numerics`) | MIT OR Apache-2.0 | Copyright (c) Microsoft Corporation | https://github.com/microsoft/windows-rs |
| **webview2-com** (`webview2-com`) | MIT | webview2-rs contributors | https://github.com/wravery/webview2-rs |
| **Other direct Rust crates** (`plist`, `num-bigint`, `hex`, `regex`, `url`, `rand`, `log`, `unicode-normalization`) | MIT / Apache-2.0 (`unicode-normalization`: also Unicode-3.0) | Respective crate authors (see `src-tauri/Cargo.lock`) | https://crates.io |

---

## Standard License References

- **MIT License**: https://opensource.org/licenses/MIT
- **Apache License, Version 2.0**: https://www.apache.org/licenses/LICENSE-2.0
- **Mozilla Public License, Version 2.0 (MPL-2.0)**: https://mozilla.org/MPL/2.0/
- **SIL Open Font License, Version 1.1 (OFL-1.1)**: https://scripts.sil.org/OFL
- **Unicode License v3 (`Unicode-3.0`)**: https://www.unicode.org/license.txt
