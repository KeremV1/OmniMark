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
| `opus.opus` | Ogg Opus, mono; OmniMark does not support Opus and must say so |
| `truncated.flac` | The first half of the bytes of `count.flac`, a damaged file |

The commands that made the files were not recorded. According to the files, FFmpeg wrote the
`.m4a`, `.flac` and `.opus` ones and libsndfile wrote `count.ogg`.
