#!/usr/bin/env bash
# 手动打包 APK：cargo 编 cdylib → aapt2 出清单 → 塞 .so → 对齐 → 签名。
# 比 cargo-apk 快，因为它不会顺手把两个桌面 bin 也链一遍。
set -euo pipefail

: "${ANDROID_HOME:?请先 export ANDROID_HOME}"
: "${NDK_HOME:?请先 export NDK_HOME}"
: "${JAVA_HOME:?请先 export JAVA_HOME（JDK 17）}"

BT="$ANDROID_HOME/build-tools/36.0.0"
AJ="$ANDROID_HOME/platforms/android-36/android.jar"
export PATH="$HOME/.cargo/bin:$JAVA_HOME/bin:$PATH"
# 用 Cargo.toml 的 release 配置（thin LTO + 单 codegen 单元 + opt-level 3）。
# 之前这里把 LTO 关掉、opt-level 压到 2，移动端数值运算因此慢了约两成。
export CARGO_PROFILE_RELEASE_LTO=thin
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1
export CARGO_PROFILE_RELEASE_OPT_LEVEL=3

rustup target add aarch64-linux-android >/dev/null 2>&1 || true

echo "==> 1/6 编译 aarch64 cdylib"
cargo build --release --lib --target aarch64-linux-android

echo "==> 2/6 编译资源"
rm -rf apk_out && mkdir -p apk_out/lib/arm64-v8a
"$BT/aapt2" compile --dir android/res -o apk_out/res.zip

echo "==> 3/7 编译 Java 壳（MainActivity：权限弹框 + SAF 目录选择）"
rm -rf apk_out/java apk_out/dex && mkdir -p apk_out/java apk_out/dex
"$JAVA_HOME/bin/javac" -source 8 -target 8 -Xlint:-options \
    -bootclasspath "$AJ" -classpath "$AJ" \
    -d apk_out/java android/java/com/rynthv/mobile/*.java
"$BT/d8" --lib "$AJ" --min-api 26 --output apk_out/dex apk_out/java/com/rynthv/mobile/*.class
cp apk_out/dex/classes.dex apk_out/classes.dex

echo "==> 3/7 生成基础 APK"
"$BT/aapt2" link -o apk_out/base.apk -I "$AJ" \
    --manifest android/AndroidManifest.xml -R apk_out/res.zip \
    --min-sdk-version 26 --target-sdk-version 29 \
    --version-code 121 --version-name 0.12.41

echo "==> 4/7 放入 dex 与原生库（.so 不压缩）"
(cd apk_out && zip -q base.apk classes.dex)
cp target/aarch64-linux-android/release/librynthv.so apk_out/lib/arm64-v8a/
"$NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-strip" \
    --strip-unneeded apk_out/lib/arm64-v8a/librynthv.so
(cd apk_out && zip -q -0 -X base.apk lib/arm64-v8a/librynthv.so)
# ONNX Runtime（GAME 模型推理用）：APK 里压缩存放以缩小体积，安装时解压到 nativeLibraryDir
#（清单 extractNativeLibs="true"），运行时由 src/game/ort.rs 用 dlopen("libonnxruntime.so") 加载。
cp android/libs/arm64-v8a/libonnxruntime.so apk_out/lib/arm64-v8a/
(cd apk_out && zip -q -9 base.apk lib/arm64-v8a/libonnxruntime.so)

echo "==> 5/7 4 字节对齐"
"$BT/zipalign" -f -p 4 apk_out/base.apk apk_out/aligned.apk

echo "==> 6/7 签名（首次会生成调试密钥）"
if [ ! -f android/debug.keystore ]; then
    "$JAVA_HOME/bin/keytool" -genkeypair -keystore android/debug.keystore \
        -storepass android -keypass android -alias androiddebugkey \
        -keyalg RSA -keysize 2048 -validity 10000 \
        -dname "CN=Android Debug,O=Android,C=US" >/dev/null 2>&1
fi
"$BT/apksigner" sign --ks android/debug.keystore \
    --ks-pass pass:android --key-pass pass:android \
    --out apk_out/RynthV-android.apk apk_out/aligned.apk

echo
echo "产物：apk_out/RynthV-android.apk"