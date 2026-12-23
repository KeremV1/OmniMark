# Audio test files

A voice counts from one to five. All files hold the recording of
[`test.wav`](../markitdown/files/test.wav) from Microsoft
[MarkItDown](https://github.com/microsoft/markitdown), converted to other formats: a comparison of the
decoded samples gives the same recording with the same timing. MarkItDown is MIT licensed, Copyright (c)
Microsoft Corporation; the license text is in
[`LICENSE-MARKITDOWN`](../markitdown/LICENSE-MARKITDOWN) and applies to these copies too.

| File | Contents |
| --- | --- |
| `alac.m4a` | Apple Lossless, 48 kHz, mono |
| `count.flac` | FLAC, 44.1 kHz, stereo |
| `count.ogg` | Ogg Vorbis, 48 kHz, stereo |
| `opus.opus` | Ogg Opus, mono |
| `voice-message.opus` | The recording twice with 3 s of silence between, encoded like a voice message: Ogg Opus, 16 kbit/s, mono, 60 ms packets, discontinuous transmission |
| `truncated.flac` | The first half of the bytes of `count.flac`, a damaged file |

The commands that made the files were not recorded. According to the files, FFmpeg wrote the
`.m4a`, `.flac` and `opus.opus` ones and libsndfile wrote `count.ogg`. `voice-message.opus` was made with
the Rust crate `opus-pure` 0.2.6.
