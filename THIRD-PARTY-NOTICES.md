# THIRD-PARTY-NOTICES

## Clean-Room Implementation Statement / クリーンルーム実装声明

`dotrs-audio-cli` (`v0.1.0`) is an independent, clean-room, Pure Safe Rust
(`#![no_std]` with `alloc`, `#![forbid(unsafe_code)]`, zero external crates.io
dependencies) command-line audio tool built on top of the local `dotrs` and
`dotrs-audio` libraries.

- No external crates.io packages are used anywhere in the workspace.
- No GPL, LGPL, AGPL, or MPL licensed code has been referenced, copied, or
  included.
- No third-party source code or binary media assets are bundled.

`dotrs-audio-cli` (`v0.1.0`) は、ローカルの `dotrs` および `dotrs-audio`
ライブラリを基盤とし、外部 crates.io 依存ゼロ・`#![no_std]` + `alloc`・
`#![forbid(unsafe_code)]` で新規に書き起こしたクリーンルーム実装です。
GPL / LGPL / AGPL / MPL 等のコピーレフト・制限付きライセンスに属するコードの
参照および混入は一切ありません。また、第三者のソースコードや音声アセットは
一切同梱していません。

## Local Workspace Foundations / 基盤ライブラリ

- **`dotrs`** (`../dotrs/crates/dotrs`): Local `#![no_std]` cross-platform
  standard library foundation (console I/O, filesystem, process, threading,
  diagnostics, math, hashing, and standalone runtime).
- **`dotrs-audio`** (`../dotrs-audio/crates/dotrs-audio`): Local `#![no_std]`
  cross-platform audio engine, synthesizer, MML sequencer, mixer, device I/O,
  and multi-format codec library.

For OS API details and lower-level codec notices in the underlying libraries,
see the `THIRD-PARTY-NOTICES.md` file in each repository.

## Public Technical Specifications Referenced / 参照する公開標準仕様

All container parsing, encoding, decoding, sequencing, and synthesis behaviors
exposed through `dotrs-audio-cli` follow publicly documented open standards and
audio engineering specifications:

- **RIFF / WAVE / RF64 / Wave64**:
  Microsoft/IBM RIFF WAVE specification, EBU Tech 3306 (RF64 / BW64), and Sony
  Wave64 container format specification.
- **AIFF / AIFF-C**:
  Electronic Arts IFF-85 and Apple AIFF / AIFF-C specifications (including
  IMA4 ADPCM and G.711 A-law / mu-law).
- **AU / SND**:
  NeXT / Sun Audio file format specification.
- **QOA (Quite OK Audio)**:
  Public Quite OK Audio format specification.
- **FLAC**:
  IETF RFC 9639 (Free Lossless Audio Codec).
- **Ogg Container**:
  IETF RFC 3533 (Ogg Encapsulation Format) and RFC 5334 (Ogg Media Types).
- **Vorbis I**:
  Xiph.Org Vorbis I specification (including Vorbis Comment loop metadata).
- **Opus / Ogg Opus**:
  IETF RFC 6716 (Opus Audio Codec), RFC 7845 (Ogg Encapsulation for the Opus
  Audio Codec), and RFC 8251 (Updates to Opus Audio Codec).
- **MPEG Layer III (MP3)**:
  ISO/IEC 11172-3 / 13818-3 MPEG Audio Layer III framing and public VBR /
  gapless tag conventions.
- **ALAC / CAF / ISO BMFF (M4A)**:
  Apple Lossless Audio Codec (ALAC), Apple Core Audio Format (CAF), and
  ISO/IEC 14496-12 (ISO Base Media File Format).
- **WavPack**:
  Public WavPack lossless, float32, and hybrid correction (`.wv` / `.wvc`)
  format specification.
- **SMF 1.0 / GM1**:
  Standard MIDI Files 1.0 specification and General MIDI System Level 1
  conventions.
- **Audio Synthesis and DSP Fundamentals**:
  Publicly documented 2A03-style APU waveform architectures (pulse, triangle,
  noise, DPCM), PolyBLEP anti-aliased oscillators, Robert Bristow-Johnson (RBJ)
  Audio EQ Cookbook biquad filters, and standard dBFS / RMS / Peak metering
  formulas.
