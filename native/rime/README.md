# Android 原生 Rime 引擎

项目内的 `jniLibs/arm64-v8a/librime.so` 和 `jniLibs/x86_64/librime.so` 使用 [librime 1.17.0](https://github.com/rime/librime/tree/56737cd29a4d393a104a2098ece3697aa2810465) 上游源码编译。与引擎完全匹配的 C 头文件保存在 `include/rime_api.h`。`../rime_bridge.c` 通过 `rime_get_api` 获取函数表。

引擎包含标准 Rime 输入组件和 `script_translator`。万象全拼使用预编译的字典和拼写索引，配置与词库由 `../wanxiang` 维护。当前引擎没有 Lua、octagram 和 predict 扩展，不能直接替换为依赖这些扩展的桌面方案。

## 重建

常规 APK 构建直接使用已编译的库。重建引擎需要 Linux x86-64、Android NDK r28c、Boost 1.91.0 头文件、Python 3.12 或更高、CMake、Ninja、curl 和 GNU readelf。开发时采用 CMake 4.5.0 和 Ninja 1.13.2。将 `ANDROID_NDK_HOME` 指向 NDK 根目录，`BOOST_HEADERS` 指向含 `boost/regex.hpp` 的目录。在项目根目录运行下面的命令。

```sh
python3 native/rime/rebuild.py
```

可用 `--output` 将结果写到其他目录，用 `-j` 限制并发编译数。脚本从 GitHub 获取按提交和 SHA-256 固定的源码包，默认保存在 `~/.cache/relay-ssh/rime-1.17.0`。可通过 `--cache` 指定已有缓存。所有包齐全后可离线重建。

依赖包括 LevelDB、Snappy、marisa-trie、yaml-cpp、OpenCC 和 Boost 头文件。脚本中的版本取自上游仓库的子模块和 Trime 3.3.13 使用的提交组合。构建只编译所列上游源码，使用本目录的 CMake 工程，没有引入 Trime 的 APK、JNI 或前端。第三方许可随应用打包在 `assets/licenses/librime.txt`。

目标为 Android API 26。NDK 的 C++ 运行库和第三方依赖静态链接到引擎。所有 LOAD 段均按 16 KiB 对齐。动态依赖限于系统库 libdl、liblog、libm 和 libc。构建完成后，脚本校验 C API 入口、段对齐及动态依赖，再替换库。
