# RynthV Tracy（Android）

> **⚠ AI 制作声明**：本仓库的移植代码、文档、打包脚本与发布说明由 **AI 编程助手生成**（由作者提出需求、审阅结果并在真机测试验证后提交）。上游 RynthV 引擎（`cubeww/rynthv` 及其派生 `aosumi-rena/rynthv`、`LuoTianyiofRabbit/rynthvx`）为人类作者作品，仍归原项目作者所有并按 MIT 许可授权。使用或引用本仓库代码时请注意其中的 AI 生成部分。

> **本仓库是 [RynthV](https://github.com/cubeww/rynthv) 的 Android 移植分支（fork）**，派生自已公开的 RynthV 引擎（`cubeww/rynthv` → `aosumi-rena/rynthv` → `LuoTianyiofRabbit/rynthvx`），沿用上游 MIT 许可。所有移植改动集中于 Android 适配、arm64 内核、打包脚本与移动端界面调整，原引擎与上游版权仍归原项目作者。

仓库地址：<https://github.com/miemieyeqwq/RynthV-Tracy>（公开）。本项目在保留上游引擎、界面与工程格式的前提下，将其移植为可在 Android 设备上安装并运行的独立应用，包名 `com.rynthv.mobile`，当前版本 **0.12.41（versionCode 121）**。

## 一、项目来源

本项目为二次移植，代码来源依次为：

| 层级 | 仓库 | 说明 |
| --- | --- | --- |
| 原始上游 | [`cubeww/rynthv`](https://github.com/cubeww/rynthv) | MIT 许可，Rust + egui/eframe + wgpu 实现 |
| 派生分支 | [`aosumi-rena/rynthv`](https://github.com/aosumi-rena/rynthv) | 功能演进 |
| 派生分支 | [`LuoTianyiofRabbit/rynthvx`](https://github.com/LuoTianyiofRabbit/rynthvx) | 性能优化，作为本次移植的主要对照实现 |
| 本仓库 | `miemieyeqwq/RynthV-Tracy` | 上述 RynthV 的 Android 移植分支（fork） |

引擎、界面布局、模型推理图结构与工程文件格式均沿用上游实现，未以删除功能的方式换取编译通过。

## 二、技术构成

- **语言与运行时**：Rust（stable 工具链），通过 `cdylib` 提供 `android_main` 入口。
- **界面**：egui / eframe，Android 后端为 `android-native-activity`；图形后端为 Vulkan，回退 GLES。
- **推理**：CPU 推理，卷积内核按架构选择实现。上游仅提供 x86-64 SSE2 内核，本项目补充了 aarch64 NEON 内核与标量兜底，NEON 结果与 SSE2 逐位一致。
- **音频输出**：cpal，Android 走 AAudio 后端。
- **工程格式**：SVP（JSON）读写；导出支持 WAV、MP3、FLAC、OGG。

## 三、构建环境

已验证的构建环境为 Ubuntu（x86-64），组件如下：

- Rust stable（工程内 `rust-toolchain.toml` 指定 1.99.0），目标 `aarch64-linux-android`
- Android NDK r27c
- Android SDK：platform 34 / 35 / 36，build-tools 36.0.0
- JDK 17

所需环境变量：

```bash
export ANDROID_HOME=$HOME/android/sdk
export NDK_HOME=$HOME/android/android-ndk-r27c
export JAVA_HOME=$HOME/android/jdk-17.0.13+11
export PATH=$HOME/.cargo/bin:$PATH
```

## 四、构建与打包

仓库根目录的 `package-apk.sh` 完成全部打包步骤，单轮耗时约 6 至 8 分钟：

```bash
# 首次构建：写入本机 NDK 路径（.cargo/config.toml 不入库，按自己机器修改）
cp .cargo/config.toml.example .cargo/config.toml
# 把其中 /path/to/android-ndk-r27c 改成 $NDK_HOME 的实际路径

./package-apk.sh
```

仓库已包含 `android/libs/arm64-v8a/libonnxruntime.so`（ONNX Runtime 1.18.0 安卓 arm64 库）、`assets/fonts/` 思源黑体与 `assets/branding/`、`android/res/` 图标，可直接构建；`assets/bundled/`、`target/`、`apk_out/` 与 `android/debug.keystore` 不入库（见 `.gitignore`）。`android/debug.keystore` 首次打包时由脚本自动生成。

脚本依次执行：

1. `cargo build --release --lib --target aarch64-linux-android`，产出 `librynthv.so`
2. `aapt2 compile` 编译 `android/res`
3. `javac` 编译 Java 外壳（`MainActivity`，负责运行时权限与 SAF 目录选择），`d8` 生成 `classes.dex`
4. `aapt2 link` 生成基础 APK（`minSdk 26`、`targetSdk 29`），版本号取自脚本内 `--version-code` / `--version-name`
5. 写入 `classes.dex` 与原生库；`librynthv.so` 以 `zip -0` 不压缩方式存放并已 `llvm-strip` 剥离符号，`libonnxruntime.so` 压缩存放（安装时解压到 nativeLibraryDir）
6. `zipalign -f -p 4` 对齐，`apksigner` 使用 `android/debug.keystore` 签名
7. 产物输出至 `apk_out/RynthV-android.apk`

版本号需在四处同步修改：`Cargo.toml` 第 3 行、`android/AndroidManifest.xml` 第 4 至 5 行、`package-apk.sh` 中 `aapt2 link` 的 `--version-code` 与 `--version-name`。

构建参数说明：自 0.12.18 起，`package-apk.sh` 不再压制优化，直接采用 `Cargo.toml` 的 release 配置（thin LTO、`codegen-units=1`、`opt-level=3`）。此前脚本把 LTO 关闭并把 `opt-level` 压到 2，移动端合成明显偏慢；恢复后同一版本编译约 5 分钟，安装包体积同时下降约 3 MB。

产物校验方式：

```bash
$ANDROID_HOME/build-tools/36.0.0/aapt2 dump badging apk_out/RynthV-android.apk | head -1
unzip -o -q apk_out/RynthV-android.apk lib/arm64-v8a/librynthv.so
md5sum lib/arm64-v8a/librynthv.so
```

## 五、安装

APK 仅包含 `arm64-v8a` 原生库，适用于 64 位 ARM 设备。本版本已在华为麒麟 985（Mali-G77，HarmonyOS）真机验证。

安装后首次启动需授予存储读取权限，用于访问声库、词典与工程文件。

## 六、数据目录

| 用途 | 路径 |
| --- | --- |
| 应用数据根目录 | `/storage/emulated/0/Android/data/com.rynthv.mobile/files/RynthV` |
| 应用配置目录 | `/data/user/0/com.rynthv.mobile/files/RynthV` |
| 声库目录 | 默认为 `/sdcard/MySinger`，可在「管理歌声」中设置 |
| 发音词典（外部） | `<数据根目录>/Dictionaries/clf-data`（不再随包内置；也可在设置里指定词典目录） |
| 标准版词典目录 | `/storage/emulated/0/Download/RynthMDict` 等四个候选路径，见使用说明 |
| 时长模型目录 | `<数据根目录>/models/duration`、`/sdcard/MySinger/models/duration` |

## 七、内置资源

自 0.12.31 起，发音词典（clf-data）与时长模型（.dnni）**不再随安装包内置**：安装包不再包含约 26 MB 的词典与时长模型数据，首次启动也不需要在后台解压，不占应用私有空间。

词典改从手机上的目录读取，按以下顺序查找：

1. 设置里指定的词典目录（选 `clf-data` 本身或其上级 `Dictionaries` 都行）
2. 标准文件夹 `RynthV/Dictionaries`（里面放一个 `clf-data` 文件夹即可）
3. 旧版常见位置：`/sdcard/RynthV/Dictionaries`、`/sdcard/MySinger/clf-data`、`/sdcard/MySinger`、`/sdcard/Download/RynthMDict`、`/sdcard/Download/clf-data`

每次查找都会重新扫描一次（没有缓存、没有解压），用户把词典拷进来后不必重启应用。找不到词典时会提示「找不到发音词典：词典不再随安装包内置，请把 clf-data 文件夹放到 RynthV/Dictionaries 里」。

时长模型只扫描用户目录：`<数据根目录>/models/duration`、`/sdcard/MySinger/models/duration`、`<应用配置目录>/models/duration`。

> 仓库说明：旧版曾放在 `assets/bundled/` 的 `clf-data.tar.gz` 与 `duration.tar.xz` 自 0.12.31 起已无代码引用，已从仓库忽略（`.gitignore`）；需要旧词典时请从旧版 APK 或 0.12.30 及以前的源码包中获取。

标准版（R2）声库的共享资源搜索顺序相应调整为：用户词典目录优先，其后为用户 `Download/RynthMDict` 等四个候选目录。

### 词典包兼容性

自 0.12.19 起同时支持两种词典包形态：

- 旧版：`<语言>-xsampa-dict.txt` 加 `<语言>-xsampa-phones.txt`，普通话音素为 XSAMPA。
- 新版：只提供 `<语言>-dict.txt` 与 `phoneme-table.tsv`（`clf-data2` 一类），普通话音素为系统写法（`zh` / `ir`）。程序读入后按 `phoneme-table.tsv` 的对应列换算成声库使用的 XSAMPA，并按表里的 `vowel` / `diphthong` 类别生成元音表。

查找顺序为用户指定的词典目录、自动找到的词典目录（`RynthV/Dictionaries` 等）；两者都缺该文件时才报错。

## 八、功能范围

已支持：

- 完整编辑器界面：编排视图、钢琴卷帘、参数车道、歌词与音素编辑
- 歌声合成：**仅支持 SV1 声库、SV2 声库（含 v200 / v201）、SV2 版本 1 兼容声库、SV1 标准版 R2 声库**；**不支持 UTAU 声库（`voicebank` 目录 / `oto.ini`）与 DiffSinger 声库（`dsconfig.yaml` / ONNX）**，也没有声库导入向导（可导入 `.ust` / `.ustx` 等工程文件，但只是工程格式转换，不代表能使用 UTAU 声库发声）
- 自动处理 → 从音频提取音符：移植 openvpi/GAME（v1.0.3 ONNX 模型）识别音高、起止与发声并写入新歌声轨「音频提取」（模型不自带，需用户提供）
- 音频播放与导出（WAV / MP3 / FLAC / OGG）
- 工程读写（SVP）
- 声库目录扫描、声库头像识别（`profile.png` / `background.png` / `icon.png`）
- 发音词典从手机目录读取（clf-data 放到 `RynthV/Dictionaries`，不再随包分发）
- 唱法权重按时间轴容错：权重表只覆盖某一段推进、或列数与模型唱法数不一致时，按绝对帧对齐取值并按可用列混合，不再中断整台声库的合成
- 切换歌声时自动清除新声库不支持的唱法参数：声库清单取自 `style_config`（SV2）与 `.timbre_styles`（SV1）；配置未声明唱法的 SV2 声库，在模型加载完成后按模型内的唱法清单补判一次
- 渲染阶段耗时日志与门限诊断日志
- 内置词典已升级为 SV2 新版 clf-data2（合并新版 `cedict.txt` / `cedict-canto.txt` / `cmudict-07b.txt` 与日语罗马字词典，保留旧版 XSAMPA 文件供标准版引擎使用）；解压目录带版本戳，升级后自动重写，旧目录不会残留旧词典
- 音高（F0）推理分窗与音素时长取整解耦：窗口按 F0 自身帧数切分，跨窗音符按窗边界裁切；音素与音符时间线差一两帧时把差额摊到末尾音素，不再报“F0 work interval must include whole note records”
- 乐谱制作：修改菜单新增“对齐网格”（5 档网格）、“智能量化…”（节奏简化 -5～5）、“清除短静音…”（7 档阈值，实时显示可清除处数）
- 项目菜单“设置歌声”可用：选择歌声 / 管理歌声 / 取消当前音轨歌声
- SV2 时长分配对齐上游（SV2P 2.3.1）行为：时长头标量先做 [-1,1]→[0,1] 线性映射，阻塞音（塞音/塞擦音/擦音/送气音）softmax 前加 ln(0.8) 偏置，修复 k/d/t/b/g/p 等辅音分配帧数过少导致的“吞辅音”
- 自动处理 → 检测曲速：对伴奏轨音频做节拍/曲速分析（后台线程，最多给出 3 个候选 BPM，可一键写入工程曲速）
- 增量重渲染增强：编辑音符音高/歌词/音素/起止时值后，只重算改动音符及其前后各一音符、前后各两拍左右的上下文，并直接复用其余区段的 PCM 与音高曲线（休止符间隔也不再导致整轨重算）；增量路径任一步自检不通过会自动回退整轨重算
- 文件 → 导出音频（WAV）…：新增导出对话框，支持选择目标文件夹、文件名、采样率（44.1/48/96 kHz）、位深（16/24/32 位浮点）、单声道/立体声，以及混音导出或按音轨分别导出 WAV
- 乐谱制作补齐：修改菜单新增“重置音素”“重置时值与音素”“重置走音音符”“解除组链接”，以及“升高半音 / 降低半音”移调；“解除组链接”会把当前音符组引用复制为独立副本，不再与其他音轨共享
- 自动处理 → 装饰所选音符…：移植上游 ornamentation 模型推理，对所选音符做前后装饰音切分（需提供 `ornamentation.dnni` 模型文件，留空时自动在配置目录与 Download / Documents 等目录查找）
- 轨道效果器（右侧工具栏「效果」列，fx 图标）：按歌声音轨分别保存的齐唱、空间声效（房间，可拖动声源坐标）、均衡（三段峰值 + 低架）、压缩、混响；参数写入 `track.mixer.fxParams` / `mixer.choir`，与上游 RynthV 工程格式一致；实时预览逐音符组处理、合成完成后与导出整轨连续处理并补混响尾音

- 0.12.41：
  - 支持新版 R3（SV2 2.3.x）声库的识别与加载：解析扩展唱法声明（`Soft:name=Air:scale_f0=0.5:gain=-3` 形式的逐唱法参数）与声库级参数，允许空 `style_config` 声明
  - 声库扫描遇到混在目录里的非歌声/损坏 DNNI 文件时不再整库判失败：跳过坏文件，只要其余文件能给出完整配置即正常列出；缺少本地时长模型但共享时长模型目录可用时也不再误报不可用
- 0.12.40：
  - 修复「默认语言有时候不发声」：跨语言歌词兜底只采用声库确实带有音素表的语言，避免把歌词换成静音音素；汉字与假名混写的日文歌词（如「恋しくて」）按文字分段解析并逐音节记录语言，不再整条跳过
  - 修复效果器/多轨混音出现爆音、杂音：效果链处理时启用 ARM64/x86 非规格化数清零，尾部混响不再拖慢处理；最终混音与实时预览统一做平滑软限幅（0.9 以下直通，超过后平滑压到 ±1 内），避免房间反射与多轨叠加超过 0 dBFS 造成硬削波
- 0.12.39：
  - 恢复上游 RynthV 完整轨道效果器：右侧工具栏新增带 fx 图标的「效果」列，含齐唱、空间声效（房间）、均衡、压缩、混响；按歌声音轨保存到 `mixer.fxParams` / `mixer.choir`，预览与导出均生效（整轨连续处理并追加混响尾音）
  - 移除 0.12.37 新增的「项目 → 混音器… / 齐唱…」简化对话框及相关音频域齐唱代码；其余功能与 0.12.38 相同
- 0.12.38：
  - 修复中文声库（含 Flat 声库）唱日文假名歌词时解析不到读音、整首歌近乎无声的问题：声库默认语言查不到时按歌词文字自动尝试对应语言（假名→日语、谚文→韩语、汉字→普通话/粤语、拉丁字母→英语）
  - 安装声库包（.svpk / .sfpk / .zip）时，若包内没有 `voice.nofs`，也会按 SV2 声库目录（版本目录中的 `.dnni` 模型）识别并安装
- 0.12.37：
  - 新增「项目 → 混音器…」：移植 RynthVX 的效果链（空间定位 / 均衡器 / 压缩器 / 混响）并在混音阶段逐轨施加；支持每轨静音、独奏、音量、声像调节，效果参数与 RynthVX 的 `mixer.fxParams` 字段一致
  - 新增「项目 → 齐唱…」：音频域齐唱（人数 1～8，音高分散、起唱时间分散、声像宽度、随机种子），兼容 RynthVX 的 `voice.choirNumStems / choirSeatingSeed / choirSeatingSeparation`，所有声库可用
  - 导出选项支持 `bypassPan / bypassGain / bypassEffects`；伴奏轨同样支持效果器
  - 支持读取含 RynthVX 齐唱设置（`choir*` 字段）的 SVP 工程，不再因未知 voice 字段报不支持
- 0.12.36：
  - 修「SV2 声库文件夹改名后不识别」：声库扫描原来要求最外层目录名必须是 UUID，改名后被跳过。现在目录名不是 UUID 时，先从版本目录里的 `.dnni` 文件名（`<uuid>.dnni` 或 `<uuid>_51584_main.dnni`）找回原 UUID，所以已有工程里的选择仍然有效；找不到原 UUID 时按目录名散列出固定 UUID
  - 版本子目录被改名（不再是 `201`、`100` 这样的数字）时，用声库配置里自带的 version 兜底
  - 声库加载时的 id 与声库列表使用同一套规则，改名后的声库选中即可加载
- 0.12.35：
  - 新增「自动处理 → 从音频提取音符」：移植 openvpi/GAME（v1.0.3 ONNX 模型）的音高/起止/发声识别，从当前伴奏音频轨提取音符并写入一条新的歌声轨「音频提取」
  - 运行库不内置模型：需要把 `GAME-1.0.3-small-onnx.zip` 解压到手机，在对话框里点「选择模型目录…」指定解压出的文件夹（也可放进 Download、`/sdcard/RynthV/GAME` 等目录自动探测），路径记在配置目录 `game.json`
  - 内置 ONNX Runtime 1.18.0 安卓 arm64 运行库（`libonnxruntime.so`，压缩存放，运行时由 `src/game/ort.rs` 动态加载）；静音切片（-40 dB / 最短 1 s / 最长保留 0.1 s 静音）与 20 s 长片段自动切分，控制手机内存占用
  - 对话框支持语种（通用/中/英/日/粤）、切分阈值与发声阈值，后台线程提取并显示进度，完成后可预览音符数、音域并一键写入新音轨
- 0.12.34：
  - 修「调张力没反应」：张力谱修正的基准形状改为激励里真正驱动 LF 脉冲的那个形状（0.1～3.0），并先夹到脉冲方程可用的 0.3～2.7 再算比值。此前读物理特征的第 3 通道，常落在区间外，被端点一夹修正量恒为 0
  - 修「有张力曲线时滑块失效」：参数曲线原来会整体顶掉面板标量，现在张力曲线叠加到面板值上再夹到 [-1,1]（其它参数行为不变）
  - 形状顶到 0.3/2.7 端点、没有推出余量时，改用等效高频倾斜（±6 dB，正张力上扬、负张力衰减），保证每台声库两个方向都听得出差别；气声支路按张力做最多 ±3 dB 的明暗倾斜
  - 新增日志：「合成：歌声参数 响度… 张力…」「张力：张力系数 … LF 形状 … 谱修正 … dB」「切换歌声：沿用本音符组原张力 …」，便于现场核对张力是否真的进了渲染
- 0.12.33：
  - 修正张力方向：vocoder 的 LF 形状修正改为直接使用 `voice.tension`（界面正张力在采样时已取反为负值，负值把脉冲形状推向 0.1，高次谐波增强 → 更紧、更有力气；负张力推向 3.0，高次谐波衰减 → 更松）。此前 `voice_control.rs` 里又取了一次反，等于双重取反，方向与上游相反
  - 张力不再拉低音量：`scalars.rs` 的主增益去掉 `-6 dB × 张力` 项，正张力只改谱倾斜与脉冲形状，不再让声音变小（响度、气声、性别、发声等其它项原样不动）
  - 其余代码与 0.12.32 相同：仍不内置词典与时长模型，保留 0.12.32 的提速与 chirp 修复
- 0.12.32：
  - 撤回张力相关改动：0.12.31 里翻转过 vocoder 的张力符号、并给张力谱修正加过缓存，导致声音不对。本版 `voice_control.rs` 与 `excitation.rs`（LF 激励谱）逐字节回到 0.12.30，张力方向、脉冲形状、谱修正逻辑与 0.12.30 完全一致，不做任何张力求值上的改动
  - 修掉 chirp-Z 的相位错误：0.12.31 把 chirp 改成复旋转递推时把虚部符号算反了（得到的是共轭），整个激励谱相位随之翻转，听感发闷/发毛。现在递推改为按原公式的 `[cos, -sin]` 取值，只有在频率系数没变时才复用缓存，采样值与 0.12.30 逐位相同
  - 其余提速只保留不改变采样值的部分：相对注意力按 query 帧并行（每帧内部累加顺序不变）、chirp/卷积核按频率系数缓存、SV2 音高整句帧特征按句缓存、仿射与卷积并行门槛降到 768K/96K MAC
  - 仍然不内置发音词典与时长模型（安装包约 24.6 MB）
- 0.12.31：
  - 不再内置发音词典与时长模型：`assets/bundled` 下的 clf-data 与 duration 不再用 `include_bytes!` 编进 `.so`，安装包体积减少约 26 MB，首次启动不再解压、不占应用私有目录。词典按「设置里选的词典目录 → `RynthV/Dictionaries` → 旧版常见位置（`MySinger/clf-data`、`Download/RynthMDict` 等）」的顺序每次重新扫描，拷入后不用重启；找不到时提示「找不到发音词典：词典不再随安装包内置，请把 clf-data 文件夹放到 RynthV/Dictionaries 里」。时长模型只扫描用户目录（`RynthV/models/duration` 等）
  - 渲染提速（SV1 / SV2 共用推理内核，不改变听感）：
    - 相对注意力按 query 帧并行：query 帧数 ≥ 16 时用 4 线程池按帧切块，每帧内部累加顺序不变
    - 声码器 chirp-Z 缓存：同一音高的连续帧复用 chirp 与 kernel FFT；chirp 改复旋转递推，每 32 点用精确公式重新对齐
    - LF 激励谱按脉冲形状缓存：形状变化 ≤ 1e-4 的连续帧不再重算谐波谱
    - 张力谱修正按 (基频, 形状, 张力) 缓存：同一音高连续帧不再逐帧重解 LF 脉冲方程
    - SV2 音高按句缓存整句帧特征：分窗推理时每窗不再重复展开整句帧特征
    - 仿射层与卷积层的并行门槛由 2M / 256K MAC 降到 768K / 96K MAC，中等规模的层也能分到 4 个核
- 0.12.30：
  - 渲染提速（SV1 / SV2 共用推理内核）：
    - 逐元素激活函数 aarch64 NEON 化：sigmoid / SiLU 由 4 通道向量多项式计算；tanh（GRU 候选激活、门控激活）改为 2·sigmoid(2x)−1 的 NEON 多项式，取代逐元素平台 libm 调用（F0/音色阶段的扩张卷积门控是逐帧成千上万次 tanh/sigmoid，原先走标量库函数最耗时）
    - 稠密仿射层按 4 帧分块、每行权重只读一次，同时累加 4 帧（权重访存降到 1/4）；单帧（GRU 等）路径一次算 4 行、每行两路累加器
    - 音高、音色、时长三个阶段全部经过这两个内核，长曲目的音高阶段耗时明显下降
  - R1 标准版（STD）引擎第一步：新增 `src/synthesis/r1_std/`，解析 `master.s5l` 文件头与 `master.s5d` 几何参数（单元数、帧步长、谐波上限、噪声分带/bin、采样率、音色变换表），并移植了 s5d 单元目录与存储帧（LLSM2 layer1：f0、rd、vt 谱包络差分编码、谐波相位、噪声 PSD 与分带包络、原始波形片段、轮廓）的完整解码器；声库卡片会显示自检信息。单元选择与 LLSM2 渲染尚未接入
- 0.12.29：
  - 唱法名不匹配不再让整首歌合不出来：换声库后工程里常留着上一个声库的唱法（比如 Teto 的 Joyful 用在 GUMI 上），以前直接报「当前声库不支持唱法 …」整轨失败，现在只忽略这个声库没有的唱法并在日志里记一行，其余唱法照常生效
  - 音色唱法条件容错：声库自带固定唱法向量的列数与特征网络要求的宽度不一致时，按缺列补零、多列截断处理；声库没有打包固定唱法节点时按全零唱法继续，不再整个声库「暂时无法使用」
- 0.12.28：
  - 设置 → 渲染页不再卡顿：时长模型清单改为按文件 mtime/大小缓存（原先每帧都把每个 `.dnni` 重新解析一遍，几十 MB 模型直接把界面拖住），扫描目录也只在启动时算一次
  - 时长模型明细：新增「查看每个文件的识别结果」，逐个 `.dnni` 显示 ✓ 可用子模型数或 ✗ 不可用原因（角色不符、根节点子节点数不符、结构不受支持等），不用再猜为什么没认出来
  - 渲染面板新增「无法发音被跳过」区块：列出上次合成里读不出读音的歌词与出现次数，方便直接改词或补读音
- 0.12.27：
  - 音素字母表自动改写：声库表里查不到的音素先按 `phoneme-table.tsv` 的另一种写法、冒号前缀与 `6_o` / `p_t` 这类组合写法逐个试（韩语 `a` 写作 `6_o`、普通话 `ng` 写作 `:N`），能改写的就按正确音素发声，日志里记录改写结果
  - 音高时钟容错：声学前端把音素时钟多出的帧补在最后一个音符上时，音高轨迹按同一规则对齐，修掉「Rendered pitch does not cover the prepared note timeline」导致整轨合成失败
- 0.12.26：
  - 呼吸音可用：歌词写 `br`（也接受 `breath`、`br1`…`br9`）时按声库的 Common 音素表发声，不再被当成「词典里没有这条歌词」跳过
  - 词典与声库字母表不一致时自动按别名重试（如普通话后鼻音 `ng` 在词典里写作 `:N`、声库里写作 `N`），不再出现「unsupported phone」导致整条音轨合成失败
  - 未知音素改为降级成静音继续合成，并在日志里指出是第几条记录的哪个音素，避免一个生僻音素让整首歌没有声音
  - 注意力层的 q·k 点积与上下文加权累加改为 NEON FMA 向量化，进一步压缩音色阶段耗时
- 0.12.25（SV2 辅音保护与渲染提速）：
  - 短休止吸收：SV2 声库下，音符之间小于 200 ms 的间隙会并入前一个音符的时长，不再生成独立的 sil 记录，避免休止两侧的 k/d/t 等阻塞辅音被切掉
  - 阻塞辅音保底：SV2 时长分配后，塞音/塞擦音/擦音/送气音若不足 2 帧（10 ms），自动从同音符内的元音借帧补足，防止 1 帧辅音听不见
  - NEON 加速：aarch64 下仿射层的点积（全部 dense 层）、卷积内核（vfmaq_f32 + 双路累加）以及声码器分析/综合滤波器组热循环改用 ARM NEON FMA 向量化，降低音色与声码器阶段耗时

已知限制：
- 脚本（JS 宿主）尚未移植：需要桌面端 JS 宿主；联组链接已支持“解除组链接”
- 不支持 UTAU 与 DiffSinger 声库（`.ust/.ustx` 仅为工程导入）
- 齐唱为音频域实现（同一台声库的成员叠加），不是上游 RynthVX 依赖 SV2 合唱说话人模型的独立歌手音色

- SV2 声库的模型上下文（identity）尚无合法导入途径，缺失时以全零条件合成，音色与原版存在差距
- 英语标准版声库（arpabet）在本移植中尚未实现
- 标准版声库依赖外部共享资源目录（F0 模型、音素词典），未配置时该声库显示为不可用
- 标准版（SV1/Standard）声库仍为整句重算，增量仅用于 SV2 声库
- 脚本（JS 宿主 / 脚本控制台）尚未移植：侧栏「脚本」页显示「脚本运行环境尚未接入」；联组链接已支持“解除组链接”
- **不支持 UTAU 声库与 DiffSinger 声库**：声库扫描只识别 SV1 / SV2 / SV2 版本 1 兼容 / R2 标准版声库；UTAU、DiffSinger 声库放进目录不会被列出，也不能用于合成
- R1 标准版（`src/synthesis/r1_std/`）仍处于引擎接入阶段，尚未完整并入合成线程
- 歌词读音依赖词典覆盖范围，词典未收录的词条（含带数字标记的歌词）仍会被跳过并在日志中列出
- 词典与时长模型不再随包内置，需要自行把 clf-data 放到 `RynthV/Dictionaries`（时长模型放 `RynthV/models/duration`）
- 渲染速度受移动端内存带宽限制，长曲目渲染期间内存峰值可达 1.2 GB 以上

## 九、许可

上游 `cubeww/rynthv` 采用 MIT 许可，本项目沿用同一许可，详见 `LICENSE`。随仓库/安装包分发的第三方组件（思源黑体 SIL OFL 1.1、ONNX Runtime MIT 等）见 `THIRD_PARTY_NOTICES.md`；模型、词典、声库均不随项目分发。

## 十、文档

- 操作步骤与常见问题见 `使用说明.md`
- 移植改动清单见 `docs/移植改动清单.md`
