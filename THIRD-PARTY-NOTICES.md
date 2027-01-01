# Third-party notices: on-device dictation

- Telegram [TinyASR](https://github.com/dkaraush/tinyasr/tree/c2e03f26442ab2e4b9e14c3919a85eede2f86d84),
  including TinyPar and TinyLID, and the [official quantized models](https://huggingface.co/TelegramMessenger/TinyASR/tree/0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239):
  [Apache License 2.0](docs/licenses/TinyASR-Apache-2.0.txt).
  The Rust library is vendored from that commit in `ext/vendor/tinyasr` with
  changes listed in [its notes](ext/vendor/tinyasr/GEMVOICE.md) (a 1000 phrase
  context limit). GemVoice does not ship model weights.
- [Silero VAD](https://github.com/snakers4/silero-vad), downloaded with a language pack:
  [MIT license](docs/licenses/Silero-VAD-MIT.txt).
- Per the [model card](https://huggingface.co/TelegramMessenger/TinyASR/blob/0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239/README.md),
  training relied primarily on ESPnet's [YODAS v3](https://huggingface.co/datasets/espnet/yodas3)
  ([CC BY 3.0](https://creativecommons.org/licenses/by/3.0/)). The dataset
  card provides attribution for the individual sources. [kotib.ai](https://kotib.ai/)
  contributed to dataset collection and benchmarking for Uzbek.

The pack catalog, language names, preview and context tuning follow the
[Gboard Rambler integration](https://github.com/thuongtin/gboard-rambler-enhancements/pull/4).
