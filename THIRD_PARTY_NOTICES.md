# 第三方组件与许可说明

本项目整体以 MIT 许可发布，详见 `LICENSE`。以下第三方组件随仓库或构建产物一同分发，其许可归各自作者所有。

| 组件 | 位置 | 用途 | 许可 |
| --- | --- | --- | --- |
| RynthV（`cubeww/rynthv` 及派生实现） | `src/`（主体） | 歌声合成引擎、界面与工程格式的上游实现 | MIT |
| Source Han Sans CN（思源黑体，Adobe / Google） | `assets/fonts/SourceHanSansCN-*.otf` | 界面中文字体 | SIL Open Font License 1.1 |
| ONNX Runtime 1.18.0（Microsoft，`onnxruntime-android` AAR 内的 `jni/arm64-v8a/libonnxruntime.so`） | `android/libs/arm64-v8a/libonnxruntime.so` | 「从音频提取音符」中加载 GAME ONNX 模型 | MIT |

未随仓库分发的内容：

- **GAME 模型**（`GAME-1.0.3-*-onnx.zip`，openvpi/GAME）：需用户自行下载放到手机，不随安装包或源码分发。
- **发音词典与时长模型**（`clf-data`、`.dnni`）：自 0.12.31 起不再内置，由用户自行提供。
- **SV1 / SV2 / R1 / R2 声库**：不随项目分发。
- 历史遗留的 `assets/bundled/*.tar.*` 归档未被代码引用，已从仓库忽略。

`android/debug.keystore` 只是本机打包用的调试签名密钥，不纳入仓库；首次运行 `package-apk.sh` 会自动生成新的调试密钥。
