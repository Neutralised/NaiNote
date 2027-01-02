# NaiNote Android

用 Android Studio 打开 `android/`，选择 `app` 的 debug 变体。使用 JDK 21、Android SDK Platform 37.2、Build Tools 37.0.0，目标 API 37，最低 API 26。工程固定 NDK 30.0.16248370，用于编译 PDFium 的 JNI 桥和链接 Rust 核心。安装 Rust stable（含宿主链接器），确保 Android Studio 能从 PATH 调用 `cargo`。使用自定义 Rust 目录时，请先设置 `RUSTUP_HOME` 和 `CARGO_HOME` 并重启 IDE。配置 `JAVA_HOME` 和 `ANDROID_HOME` 后在本目录执行以下命令。

整章手写排版使用与 Web 共用的本地资源。构建前请安装 Node.js 22.12+ 和 pnpm 10，确保 Android Studio 能从 PATH 调用 `pnpm`。首次构建或锁文件变化后先安装依赖。

```powershell
pnpm --dir ../web install --frozen-lockfile
rustup target add aarch64-linux-android x86_64-linux-android
.\gradlew.bat :app:assembleDebug :app:testDebugUnitTest :app:lintDebug
.\gradlew.bat :app:connectedDebugAndroidTest
.\gradlew.bat :app:installDebug
```

后两条命令需要连接测试设备。至少在 API 37 模拟器上运行一次完整的仪器测试，检查 Espresso 能否正常初始化。Compose 运行库和 UI 测试由 `gradle/libs.versions.toml` 中的同一份 Compose BOM 管理。可用 `./gradlew :app:dependencyInsight --configuration debugAndroidTestRuntimeClasspath --dependency espresso-core` 检查实际解析版本。

调试包位于 `app/build/outputs/apk/debug/app-debug.apk`。启动后进入本地笔记库。点击“样本”可查看系统报告的 API 和 ABI 列表。点击第 1 页下的批注卡，检查长正文和公式源码，收起后向下滚动。第 2 页有短批注，第 3 页没有批注卡，第 4 页可展开末页批注。

## PDFium 构建与验证

`app:buildPdfium` 从 [pdfium-binaries 的 chromium/8206 发布包](https://github.com/bblanchon/pdfium-binaries/releases/tag/chromium/8206) 获取未启用 V8 和 XFA 的 Android 库。首次构建需要能访问 GitHub API 和发布附件。Gradle 按 ABI 校验 SHA-256，然后用 NDK Clang 编译 `app/src/main/c/pdfium.c`。应用仅支持 `arm64-v8a` 和 `x86_64`。APK 的 `assets/pdfium/` 包含版本及许可证。

下载缓存为 `GRADLE_USER_HOME/caches/nainote-pdfium/8206/`。网络受限时可将上述发布中的 `pdfium-android-{arm64,x64}.tgz` 两份原始压缩包放入此目录。其余依赖已缓存时可用 `./gradlew --offline :app:assembleDebug`。升级时一并更新版本、发布附件 ID 和摘要，复测所有目标 ABI。生成的库和头文件留在构建目录。

PDFium 调用在后台串行执行。只读文件描述符在文档关闭后释放，每次绘制或查找链接后释放页面。整页与高清局部按相同的视窗变换绘制，表单控件另绘一次。仅手指轻点触发链接，内部目标选择阅读顺序中的首个可见副本，HTTP 和 HTTPS 交给系统浏览器。未提供表单填写或原件编辑。

从笔记库进入“样本”后默认打开四页定位样本。点击顶部“PDF 组件”切换至[双页参考样本](../docs/assets/pdf_reference.pdf)，点击“定位样本”返回。`PdfReferenceTest` 检查裁剪与旋转后的靶心、高清窗口、蓝框、表单区域字迹、缺失外观提示和重排后的链接跳转。原版样本第二页应显示一个蓝框和一份 `42`，没有保存外观的便签即使显示默认图标也应保留提示。像素测试不识别具体文本或重复叠绘，需目视核对。

## 代码边界

- `app/src/main/kotlin/app/nainote/feature/reader` 按 `NoteView` 的可见单元顺序组织页面和独立 Markdown 章节，负责底图对齐、PDF 后台渲染和连续阅读。位图长边最多 1800 像素。
- `app/src/debug` 提供可选的样本入口，读取[本地样本](../tests/fixtures/v2/reader/reader.json)。`fixtureVersion` 只标识调试格式。样本的 `units` 和已排版的 `blocks` 是共享核心只读视图的本地投影，不编码 Loro 操作。当前预览绑定一份校验过摘要的 PDF，支持选页、重复引用、重排和独立折叠。Debug 与 Release 共用 `LibraryActivity`，Release 不打包样本。
- `app/src/test` 检查页面组合与无效输入。`app/src/androidTest` 检查可见交互，并从渲染位图读取四页共 20 个橙心。样本分别旋转 0°、90°、180°、270°，后三页带偏移裁剪。`targets` 使用旋转裁剪后左上角为原点的归一化坐标。

调试包使用 Room 保存两份内置样本的手写编辑，支持导出核心快照。账号认证使用 Ktor。点击笔记库顶部的工作区即可注册、登录、切换或退出。调试包默认连接 `http://127.0.0.1:3000`，本机运行服务端后执行 `adb reverse tcp:3000 tcp:3000`。构建时可通过环境变量 `NAINOTE_API_ORIGIN` 指定服务端 HTTPS 来源（不含 `/api/v1`）。发布包请使用 HTTPS。

## 手写预览

在页内落笔后，手势始终属于起笔页。移出再返回时继续采样，跨过相邻页也不会在该页落笔。笔迹保留完整的 `pointsBin`，显示时按页裁剪，离开和返回的位置之间不会沿边补线。放大时，超出当前视窗但仍在原页内的轨迹可在缩小后看到。两种橡皮擦都逐段裁剪笔尖轨迹，跳过完全在视窗外的移动。一次手势多次进出仍只需撤销一次。

工具栏的“撤销”和“重做”按当前笔记的编辑时间跨页执行，顶部提示受影响的页码。写一笔算一步，连续擦除多笔也只算一步。撤销后完成新的书写或有效擦除会清空重做记录，空擦、取消手势、缩放和切换工具不会。两个调试样本各自保留历史，旋屏后可继续操作。每个会话使用独立的 Loro `UndoManager`，导入样本页后清空初始化历史。工具栏根据核心返回的历史状态启用按钮，当前 Loro 默认最多保留 100 步。

在调试包中用笔在第 2 页橙心上画圈，抬笔后查看顶部页号、点数、历史采样数和归一化压力范围。用手指向上或向下滚动，展开第 1 页长批注，再回到第 2 页，旋屏后检查笔迹与橙心是否仍重合。原地加压会扩大已有墨点，抬笔时的零压力不会让墨点缩小。系统取消时丢弃当前预览。等到“已保存到本机”出现，强行停止应用再打开，确认笔迹位置、颜色和擦除缺口保持一致。重新打开后撤销栈为空。

`feature/ink` 的 `PointCodec` 每点编码三个小端 Float32。两个坐标轴均以固有页宽为单位，竖页纵坐标可超过 1。PDF 源旋转由渲染器处理，`extraRotation` 仅作用于显示与输入逆映射。协议样本 `(0.25, 0.75, 0.5)` 应得到 `0000803e0000403f0000003f`。模拟输入仅验证事件处理，真实压力、拒掌和采样率需用目标设备检查。

## D2 真机与性能记录

MatePad 11.5''S（TGR-W00，8 GB）报告 API 31、arm64-v8a、1840 × 2800。已通过阅读、手写和帧间隔测试。M-Pencil 3 手动复测确认密集书写的卡顿明显改善。真实压感范围、拒掌和端到端延迟仍待专项测试。Mate60 Pro（ALN-AL00，12 GB）待确认 API、ABI、窄屏正文与末页批注。

在解锁的平板上运行 `InkFrameTest.replay`。每组预置每笔 100 点的笔迹，再向全屏 `InkView` 回放同一段模拟笔输入。预热后统计 40 个帧回调间隔，比较缓存前后的中位数。结果只反映该设备上连续书写时的回调间隔，不包含首帧缓存构建和真实笔尖延迟。

| 已有笔迹 | 优化前 | 优化后 |
| --- | ---: | ---: |
| 10 笔 | 18.03 ms | 8.30 ms |
| 100 笔 | 167.30 ms | 8.32 ms |
| 400 笔 | 666.86 ms | 8.29 ms |

每个页面保留原始采样点，已完成的笔迹增量绘入透明位图，有荧光笔时另存底图叠色层，当前笔迹单独绘制。单页位图长边上限 2048 像素，尺寸改变后重建，视图脱离窗口后释放引用。放大后，视窗稳定 120 ms 再重绘局部高清笔迹。擦除同步修复基础和高清缓存的受影响区域。

再次点击已选中的画笔或橡皮擦可连续调节粗细并预览；画笔设置弹窗还支持独立开关“启用压感”“正片叠底”以及“恢复默认”，3 套内置画笔预设（“压感笔”“圆珠笔”“荧光笔”）各自持久化保存粗细、颜色与笔刷属性。点击 6 个颜色槽会更新当前所选画笔的颜色，不会强制切回压感笔。每次擦除手势用独立 ID 记录 `erasedSpans`，保留原始采样、对象 ID 和顺序。“整笔擦除”命中完整笔迹后整笔隐藏，已有缺口时只隐藏触及的连续部分。“局部擦除”扫到笔画中心线才切断，轻擦边缘保留原笔画，不支持单侧削薄。断口沿笔画补偿圆头半径，避免细橡皮切过粗笔画后缺口被盖住。单点笔迹在橡皮覆盖其中心时完全隐藏。两种模式共用橡皮擦直径，连续擦过多个位置仍可一步撤销。系统取消手势会恢复原状。默认的“荧光笔”采用页宽 2.5% 的等宽笔迹与半透明黄色（`0x80FFEB3B`）并开启正片叠底；开启正片叠底时单笔自交只着色一次，多笔按顺序正片叠底。选中任一橡皮擦后可按写入时的混合模式切换擦除筛选（“全部”“仅普通”“仅正片叠底”），两种擦除方式共用该筛选。段落内手写块与普通手写页共用当前画笔设置。

## UniFFI 与文档会话

`:app:buildSharedCore` 使用仓库根目录的 `Cargo.lock` 编译 [shared-core-ffi](../shared-core-ffi/)，为两种 ABI 生成 `libnainote_core.so`。Gradle 再运行同版本的宿主绑定生成器，生成 `app.nainote.core` Kotlin 接口，通过 JNA 调用。无需全局安装 `uniffi-bindgen` 或 `cargo-ndk`。首次构建需要访问 crates.io 和 Maven Central。生成文件位于 `target/`、`app/build/`，不提交。Web 端继续依赖 `shared-core`，不使用 Android 绑定。

```kotlin
val snapshot = NoteSession().use { note ->
    val page = note.addPage(Paper.Blank(note.view().defaultHeight))
    note.appendStroke(page, stroke) // app.nainote.data.core.appendStroke
    note.snapshot()
}
NoteSession.fromSnapshot(snapshot).use { copy ->
    val restored = copy.view().pages.single().strokes.single().toStroke()
}
```

- 在后台串行调用同步接口。用 `use` 或 `close()` 释放会话。`view()` 会复制整篇笔记，勿在每个采样点调用。新笔迹采用核心返回的对象 ID。`CoreException` 区分格式、功能、依赖、文档身份和对象错误。
- `fromSnapshot` 创建独立写入者。仅在持有独占存储锁且确认本地历史连续时，向 `recover` 传入原 `Writer`。本地保存需要在同一事务中持久化更新和写入者记录。`updatesSince` 接受 `version()` 返回的版本向量，传 `null` 表示从头导出。收到远端更新时，`mergeRemote` 从当前会话创建候选副本并校验增量。`RemoteCommit.save` 在 Room 事务内保存更新，成功返回后核心才将更新合入原会话。回调期间会话持锁，回调内不能再调用该会话。
- 运行 `CoreBindingsTest` 检查 PDF 和画布、整笔擦除、双副本增量、错误与日志恢复。`InkInputTest.stylusInputSurvivesCoreSnapshotAndRedraw` 检查触控笔输入经 Rust 快照重开后可重新绘制。

### 阅读器接入范围

`PreviewInk` 为每份调试样本保留一个 `ReaderSession`。首次打开时，后台将可见 PDF 页面按阅读顺序加入 Rust `NoteSession`，从 `view()` 读取核心分配的 `unitId`、源页和旋转。重复引用同一 PDF 页会得到不同的单元 ID。只读 Markdown 章节仍由样本提供，按原位置插入。切换样本或重建 Activity 时复用原会话，释放 ViewModel 时关闭输入队列，排空后关闭原生对象。

| 操作 | 阅读器与 `shared-core` 的分工 |
| --- | --- |
| 落笔 | Android 本地绘制预览，抬笔时用 `appendInk` 一次提交点列与笔刷。核心返回对象 ID 和历史状态 |
| 整笔和局部擦除 | Android 按帧合并新采样，抬笔时发送最后一批。`eraseBatch` 在核心内累计命中并预览，结束时一次写入同一手势的所有遮挡。`cancelErase` 恢复手势前的可见区间 |
| 撤销与重做 | `inkHistory` 通过 Loro 生成补偿操作，返回受影响的页面、对象 ID 和可见区间。撤销创建会恢复 `init`，撤销擦除保留其他手势的遮挡 |

`ReaderSession` 在后台按顺序调用 UniFFI。`InkView` 采集平台输入并绘制，`EraserInput` 按手势调度预览、提交和取消，`InkLayer` 管理位图与脏区修复。`InkSession` 按核心 ID 更新显示缓存，撤销和重做均使用核心返回的变化。远端更新进入同一队列。书写、组词或草稿待保存时暂缓合并。合并后刷新页面和笔迹缓存，保留本机撤销历史。

每个采样点只保存坐标和压力。Android 绘制与 Rust 命中检测都先按原始采样压力计算笔尖半径，再在两个采样点之间线性插值断口半径。这样在最小笔宽限制生效时，两端仍能得到一致的断口。UniFFI 无需传输半径数组。

`pdfSnapshot()` 等待先前的写入完成，手势未结束时拒绝生成快照。快照包含 PDF 页面描述、原始笔迹和遮挡，不包含 PDF 原件、Markdown 或本地撤销栈。

## 离线笔记库与 PDF 导入

- 点击“新建笔记”，填写标题和页数。默认一页，创建对话框允许一次创建 1 至 100 页，纸张比例由 `shared-core` 的 `Canvas::A4` 提供。空白页直接使用核心的 `Paper.Blank`，与 PDF 页面共用缩放、笔迹、擦除、历史和自动保存。
- 点击“导入 PDF”，通过系统文件选择器授权单个文件。导入时按流复制和计算 SHA-256，单个文件最多 200 MiB，单次最多 2000 页。PDFium 逐页读取有效页框和源旋转，核心校验页面并分配 ID。导入时由共享核心解析 `/UserUnit`。阅读时按页框和旋转对齐，兼容旧版记录的默认单位 1。原件写入并同步后原子移入应用私有目录。导入完成后不再依赖原 URI。相同字节复用同一个私有文件路径，每次导入都会创建独立的正文和目录条目。数据库事务失败时可能留下未引用的私有原件。
- 按目录树中的同级顺序展示文件夹和笔记，支持按名称筛选、重命名、移入回收站和恢复。允许同名，使用 `folderId` 和 `docId` 分别区分文件夹和笔记。退出阅读器后当前会话的撤销栈清空。旋屏沿用原会话。
- `WorkspaceDoc` 以 Loro `entries` 树管理笔记的 `kind`、`docId`、`name` 和 `trashed`，通过 UniFFI `WorkspaceSession` 读写。`NoteDoc` 管理正文。新建时在同一 Room 事务内写入工作区、正文初始快照、写入者、待同步标记、本地列表信息和可选 PDF 引用。工作区每次目录修改保存完整快照，笔迹编辑仅追加正文增量和更新时间。`note_stats` 只保留文档 ID、时间、页数和是否为 PDF。
- 账号从云端快照开始同步目录，按文件夹浏览笔记，点“更多”可以重命名、移动或移入回收站。登录后点“复制本地笔记”勾选要复制的笔记，原件留在本地工作区。若中途失败，弹窗会移除已复制的笔记，保留失败及尚未处理的勾选项。排除故障后可直接重试。创建端先同步目录再上传首份正文。接收端首次打开时下载，若创建端尚未上传，请稍后重新点开。已缓存笔记可离线编辑。
- 笔迹、Markdown、页面结构和资源引用保存到本机后在后台同步。编辑器单独显示云端进度，点击可重试。启动、重新联网、返回前台和通知重连时核对版本。文件传输独立于正文同步。缺少 PDF、图片或排版底图时保留占位、原稿和批注，有笔迹的章节重新排版前会请求确认。

移入回收站和恢复支持离线操作。登录后可在回收站联网核对范围并彻底删除。云端删除后若本机还有未同步内容，点回收站中的“本机恢复副本”即可阅读，通过“更多”另存为新笔记或确认丢弃。

登录后在笔记库打开“附件管理”，选择已下载正文的笔记，可一次下载全部附件或联网清理本机已同步附件缓存。其他笔记共用的文件会保留。云端空间单独显示已用、总额和上传预留，选择未使用附件后可核对受影响的隐藏引用，再确认释放。清理本机缓存不会释放云端空间。

登录后打开“云端导出”，选择已下载正文的笔记，导出 PDF 或 Markdown ZIP。重启后可在这里继续或放弃未确认的提交，也可以查看任务进度。放弃请求或移除本机记录不会取消云端任务。成品校验成功后，通过系统文件选择器保存。

## 本地保存

Room v1 为未登录工作区创建 `preview.db`，为每个已登录账号创建 `account-<userId>.db`。每个库都包含目录、正文、附件引用、恢复副本和导出记录。调试样本独立于个人笔记库。样本名与 PDF 的 SHA-256 共同标识副本。替换内置 PDF 后将打开独立副本，旧数据保留。原件在 `filesDir` 中按摘要存放，仅调试样本可从 APK 重新生成。卸载应用或清除应用数据会删除笔记。自动化测试使用独立库，建议在模拟器运行，Gradle 设备测试可能卸载应用。

- 首次打开时，在同一事务写入初始快照、版本向量、写入者和 PDF 引用。每份样本有独立的进程内写锁。正常退出后，后台队列完成已接收的动作并释放锁。
- 完成书写、有效擦除、撤销或重做后，从上次落盘的版本导出一条 Loro 更新。日志和 `writers` 中的正文版本、写入者计数、位置及待同步标记一起提交。PDF、图片和底图的引用随正文更新保存。用户导入的 PDF 还在创建时登记到 `asset_refs`。
- 显示“已保存到本机”表示事务成功。保存失败时暂停新手势，在当前会话中释放空间后点击重试。重试复用原更新。强制停止进程或关闭失败的会话会丢失尚未提交的编辑。
- 再次打开时检查记录长度、摘要与日志连续性，调用 `NoteSession.recover`，校验写入者、文档和页面后重建绘制缓存。记录损坏时停止打开，保留原记录。距上次快照达到 128 次提交，或累计增量达到 2 MiB 时，自动重写完整快照并清理已覆盖的更新日志；超过 SQLite `CursorWindow` 上限的大快照按 1 MiB 分片读取。

`WorkspaceSyncTest` 覆盖离线重开、双向编辑、草稿延迟合并、本机撤销、写库回滚、确认丢失、并发改名、复制 PDF、附件回收和云端导出恢复。`CopyLocalTest` 在复制过程中模拟部分失败，验证重试后每篇笔记只有一份副本。连接本地测试服务端时先运行 `adb reverse tcp:3018 tcp:3000`，再执行 `./gradlew :app:connectedDebugAndroidTest -Pandroid.testInstrumentationRunnerArguments.syncOrigin=http://127.0.0.1:3018`，额外用随机测试账号验证真实接口。

`NoteLibraryTest` 覆盖同名笔记、回收恢复、重复导入、错误 PDF、目录写入失败回滚与初始化刷新期间的 PDF 导入排队。`LocalNoteTest` 覆盖关闭重开、继续写入、副本隔离、大快照分片读取、事务回滚重试与损坏日志。`StylusTest` 使用 SQLite 触发器验证事务回滚和重试，并检查排队中的重做在重开后保留局部擦除。`InkFrameTest` 为帧耗时性能基准，需显式传入 `-Pandroid.testInstrumentationRunnerArguments.benchmark=true` 运行。

运行 `InkInputTest.readerHistoryStopsAtCoreLimitAndRestoresCanonicalIds` 检查 101 笔下的撤销上限和重做。`InkInputTest.fractionalCapPixelsMatchCoreHitTesting` 比较变压断口像素与核心命中结果。`StylusTest.partialEraseRoundTripsThroughReaderSnapshot` 比较即时预览与重开快照的可见区间。`CoreBindingsTest.rangeHistoryIsLocalAcrossPagesAndSurvivesRemoteEdits` 检查跨页撤销和远端擦除的保留。
