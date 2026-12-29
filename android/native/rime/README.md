# Android 原生 Rime 引擎

构建生成的 `android/build/generated/jniLibs/arm64-v8a/librime.so` 和 `android/build/generated/jniLibs/x86_64/librime.so` 使用 [librime 1.17.0](https://github.com/rime/librime/tree/56737cd29a4d393a104a2098ece3697aa2810465) 上游源码编译。与引擎完全匹配的 C 头文件保存在 `include/rime_api.h`。`../../src/main/cpp/rime_bridge.c` 通过 `rime_get_api` 获取函数表。

引擎包含标准 Rime 输入组件、`script_translator` 和 [librime-octagram](https://github.com/lotem/librime-octagram/tree/bd12863f45fbbd5c7db06d5ec8be8987b10253bf)。万象全拼使用预编译的字典和拼写索引，配置与词库由 `../wanxiang` 维护。没有引入 Lua 和 predict 扩展。

## 语法模型

Octagram 的四个 C++ 源文件随 librime 编译。`RIME_EXTRA_MODULES=(octagram)` 让默认模块组在 `initialize` 时注册 `grammar`，无需 JNI 加载其他动态库。方案里的 `grammar.language` 指定模型名，省略 `.gram` 扩展名。例如 `wanxiang-lts-zh-hans` 对应 `wanxiang-lts-zh-hans.gram`，先在 `user_data_dir` 根目录查找，再到 `shared_data_dir` 根目录查找。构建过程中不会下载或打包语法模型。

2026-12-27 对上游做了一处改动。`rebuild.py` 中的 `configure_octagram` 在未配置语言或模型无法加载时让语法组件工厂返回空指针，保留 Rime 原有的组句算法和权重。首次下载完成后，新建的输入会话可以直接加载模型。

Octagram 用只读内存映射访问模型，按语言名缓存。下载应在临时文件中进行，校验通过后再原子替换。已加载模型的同名更新会在下次引擎启动时生效。若要在当前进程刷新，需要在 Rime 的工作线程上先销毁所有输入会话，再依次调用 `finalize()`、`initialize(&traits)` 并创建新会话。每个旧会话 ID 都必须作废。

## 重建

常规 APK 构建自动执行 `:android:buildRime`，输入和输出未变时跳过编译。重建引擎需要 Linux x86-64、Android NDK r28c、Boost 1.91.0 头文件、Python 3.12 或更高、CMake、Ninja、curl 和 GNU readelf。开发时采用 CMake 4.5.0 和 Ninja 1.13.2。将 `ANDROID_NDK_HOME` 指向 NDK 根目录，`BOOST_HEADERS` 指向含 `boost/regex.hpp` 的目录。在项目根目录运行下面的命令。

```sh
python3 android/native/rime/rebuild.py -j 2
```

可用 `--output` 将结果写到其他目录，用 `-j` 限制并发编译数。脚本从 GitHub 获取按提交和 SHA-256 固定的源码包，默认保存在 `~/.cache/pico/rime-1.17.0`。可通过 `PICO_RIME_CACHE` 或 `--cache` 指定已有缓存。传入 `--offline` 后只读取缓存并校验，缺少源码会中止构建。

依赖包括 LevelDB、Snappy、marisa-trie、yaml-cpp、OpenCC 和 Boost 头文件。脚本中的版本取自上游仓库的子模块和 Trime 3.3.13 使用的提交组合。构建使用本目录的 CMake 工程，没有引入 Trime 的 APK、JNI 或前端。Octagram 按 GNU GPL 第 3 版发布。该许可证全文以及其他第三方许可随应用打包在 `android/src/main/assets/licenses/librime.txt`。

目标为 Android API 26。NDK 的 C++ 运行库和第三方依赖静态链接到引擎。所有 LOAD 段均按 16 KiB 对齐。动态依赖限于系统库 libdl、liblog、libm 和 libc。构建完成后，脚本校验 ELF 架构、C API 入口、Octagram 模块及模型加载器标识、段对齐及动态依赖，再替换库。

## 验证模型

`check_octagram.c` 是独立测试程序，使用引擎公开的 C API，检查模块、万象方案的候选和测试进程自己的 `/proc/self/maps`。以下命令从项目根目录为 x86_64 编译。验证 arm64-v8a 时将编译器前缀换成 `aarch64`，链接目录换成 `android/build/generated/jniLibs/arm64-v8a`。

```sh
"$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin/x86_64-linux-android26-clang" \
  -std=c11 -Iandroid/native/rime/include android/native/rime/check_octagram.c \
  -Landroid/build/generated/jniLibs/x86_64 -lrime -o /tmp/check_octagram
```

在隔离的 Android 测试目录放置程序和对应的 `librime.so`。将 `android/src/main/assets/rime/wanxiang.zip` 解压到 `shared`，新建空的 `user` 目录。无模型时运行第一条命令。将校验过的模型放入 `user/` 后再运行第二条命令。模型文件名应与测试方案中的语言名一致。

```sh
LD_LIBRARY_PATH="$PWD" ./check_octagram "$PWD/shared" "$PWD/user" -
LD_LIBRARY_PATH="$PWD" ./check_octagram "$PWD/shared" "$PWD/user" wanxiang-lts-zh-hans.gram
```
