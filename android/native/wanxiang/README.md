# 万象拼音离线数据

pico 使用 amzxyz 及贡献者发布的 [万象拼音基础版 v18.4.2](https://github.com/amzxyz/rime-wanxiang/releases/tag/v18.4.2)。主词表来自同一压缩包内的 [万象词库](https://github.com/amzxyz/rime-wanxiang-data)，包括原始字表、基础词、错音、多音、地名、名人和艺人。两项目均按 CC BY 4.0 许可发布，原始许可和改动摘要见 [LICENSE](LICENSE) 和 [NOTICE](NOTICE)。打包时合并到 `android/src/main/assets/licenses/wanxiang.txt`。

## 手机端行为

- 使用 `schema_id=wanxiang`，每页八个候选。沿用原版的全拼转写、简拼、拼写纠错、中文标点、字词读音和词频。保留 Rime 的 `script_translator` 用于词语和整句，包含手动拼音分隔符 `'`。
- 参照 `ime/rime/rime_ice.custom.yaml` 和 `ime/fcitx5/wetypex.json`，在全拼生成无调音节后增加双向模糊音。启用 z/zh、c/ch、s/sh、an/ang、en/eng、in/ing、ian/iang、uan/uang、on/ong，保持 n/l、r/l 分离。
- 专用于 SSH 客户端内置中文键盘。只部署全拼所需的标准 Rime 组件，启用同排相邻键纠错和万象原版错序规则。Octagram 语法模型独立分发，缺少模型时使用词频与原生组句。省去 Lua 扩展、双拼、拆字和反查输入。关闭用户词频学习和候选读音提示，构建时不读取任何个人词库或输入历史。
- `android/src/main/assets/rime/wanxiang.zip` 直接解压到 Rime 的 `shared_data_dir`。其中 `build/` 已包含编译后的 `default.yaml`、`wanxiang.schema.yaml` 以及 `table`、`prism`、`reverse` 三个二进制词典。另设可写的 `user_data_dir`，无需在手机上再次部署。

## 更新和复验

常规 APK 构建直接使用现有压缩包。仅在升级词库或修改拼写规则时需要重建。要求 Python 3.11 及以上、PyYAML 6、curl 和 64 位小端的 librime 1.17.0。运行测试还需要 unzip、C 编译器和 librime 开发头文件。若 `rime_deployer` 不在 PATH 中，可先将其所在的 bin 目录加入 PATH。测试可通过 `RIMEDIR` 指定安装前缀。

手机端使用的引擎要求 Prism 5.0。部分桌面环境虽然同为 1.17.0，却只能生成 Prism 4.0，手机可以进入方案却没有候选词。脚本会检查文件头并拒绝写入不匹配的压缩包。若桌面能直接生成 Prism 5.0，可省去下面的 Android 参数。

本项目用桌面工具编译主词表，再用 APK 提供的 x86_64 引擎在独立测试模拟器中重建拼写索引，并运行同一套候选词测试。需先设好 `ANDROID_NDK_HOME`，准备一台专用 x86_64 模拟器，选择目标的 adb 包装脚本或设置 `ANDROID_SERIAL`。脚本只在模拟器的随机临时目录工作，完成后清理该目录。

在项目根目录运行以下命令。

```sh
nix develop ./tools/android -c ./gradlew :android:buildRime
python3 android/native/wanxiang/build.py --android-adb adb
bash android/native/wanxiang/smoke.sh
```

用 `--archive /path/to/rime-wanxiang-base.zip` 可以进行离线重建。脚本会核对发行包的 SHA-256。当前预编译包的 SHA-256 为 `2132f8b71e29064091c217bb6965dbd3c659a6212fe204060f26be47ba3df1a5`。测试从压缩包新建独立的数据目录，逐键检查拼音只参与组词、候选正确且首次选词只提交一次。更换 librime 时需要同时检查手机端二进制词典兼容性，并同步更新客户端的数据版本标识。
