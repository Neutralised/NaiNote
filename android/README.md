# NaiNote Android

用 Android Studio 打开 `android/`，选择 `app` 的 debug 变体。使用 JDK 21、Android SDK 36，最低 API 26。工程固定 NDK 28.2.13676358，为后续 Rust 绑定预留。配置 `JAVA_HOME` 和 `ANDROID_HOME` 后在本目录执行以下命令。

```powershell
.\gradlew.bat :app:assembleDebug :app:testDebugUnitTest :app:lintDebug
.\gradlew.bat :app:connectedDebugAndroidTest
.\gradlew.bat :app:installDebug
```

后两条命令需要连接测试设备。调试包位于 `app/build/outputs/apk/debug/app-debug.apk`。启动后顶部显示系统报告的 API 和 ABI 列表。点击第 1 页下的批注卡，检查长正文和公式源码，收起后向下滚动。第 2 页有短批注，第 3 页没有批注卡，第 4 页可展开末页批注。

## 代码边界

- `app/src/main/kotlin/app/nainote/feature/reader` 负责页面排序、批注关联、PDF 后台渲染和连续阅读。位图长边最多 1800 像素。
- `app/src/debug` 提供启动入口，读取[本地样本](../tests/fixtures/v2/reader/reader.json)。`fixtureVersion` 只标识调试格式。和 Joyce 确认关联字段前，不将它用作服务端协议。Release 目前没有启动入口。
- `app/src/test` 检查页面组合与无效输入。`app/src/androidTest` 检查可见交互，并从渲染位图读取四页共 20 个橙心。样本分别旋转 0°、90°、180°、270°，后三页带偏移裁剪。`targets` 使用旋转裁剪后左上角为原点的归一化坐标。

Room 和 Ktor 已声明依赖。当前只支持本地只读预览，尚未接入数据库、网络、手写、公式排版或 Rust。

## 真机验收

| 设备 | 待记录 |
| --- | --- |
| HUAWEI MatePad 11.5''S，TGR-W00，8 GB | 实际 API、ABI、横竖屏切换后批注和页面位置 |
| HUAWEI M-Pencil 3，星闪连接 | 接入输入层后检查笔类型、压感范围、取消事件和拒掌 |
| HUAWEI Mate60 Pro，ALN-AL00，12 GB | 实际 API、ABI、窄屏下的正文与末页批注 |

两台设备提供的 HarmonyOS 内核版本为 5.10.43。选择 Rust 编译目标时以设备实际报告的 ABI 为准。
