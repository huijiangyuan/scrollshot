# ScrollShot

纯 Rust 编写的 macOS 原生无限制滚动截屏工具：支持**两步式框选与自动/手动滚动**、**流式自动分段（恒定内存）**，可直接输出**分段 PNG** 与**多页 PDF**。

## 核心特性

- **无限制高度 + 恒定内存**：拼接器边滚边将已确认的稳定行吐出到后台异步写盘线程，每满一段立刻编码落盘并释放内存，理论上支持数万行超长表格或网页而内存保持恒定。
- **两步式原生体验**：
  1. **框选区域**：全屏透明遮罩 + 十字参考线 + macOS Quartz 系统绝对坐标，免受刘海/菜单栏偏移影响；
  2. **手动 / 自动滚动**：选区四周显示透明穿透虚线红框（自窗口自动从录屏流中屏蔽），主窗口原地不跳动，随时切换自动或手动滚动。
- **4 种分段策略 + 实时页数换算**：
  - **不限制（单张）**
  - **按页数分段**：支持 `A4 比例 (宽 × 1.414)`、`选区屏高`、`自定义每页像素`
  - **按像素高度分段**：实时换算显示「约 N 页」
  - **按文件大小分段**：动态估算 PNG 压缩率 + 二分微调切行，严格控制每段体积不超过上限（如 `≤ 5 MB`）
- **智能空白缝切分**：在分段边界附近自动寻找低方差/低梯度行（表格行缝、段落留白），避免腰斩文字或表格单元格。
- **针对表格/代码编辑器深度优化**：
  - 三级由粗到精 + Top-12 原始像素直比，抗重复网格线、斑马纹与局部动画；
  - 支持 `dx ∈ [-24..=24] px` 横向偏移兜底匹配，自动跨过 Excel / WPS / 编辑器在 `99→100`、`999→1000`、`9999→10000` 时左侧行号栏加宽引起的整屏横向平移；
  - 滚轮事件拆分为微步长（`≤ 28 pt`），配合倍率自适应校准、瞬态静置重抓、反向回退识别（`ScrolledUp`）与三档滚动节奏（精准/标准/快速）。
- **分段 PNG / 流式多页 PDF**：内置纯 Rust 流式 PDF 1.4 写入器（无损 FlateDecode），每完成一段直接写入一页，不把全量页面堆积在内存中。

## 核心算法流程

```text
ScreenCaptureKit 选区帧 (排除自身窗口)
  │
  ▼
1. 行分带灰度量化 + 右侧滚动条排除 + 移动列过滤 + 固定顶/底栏识别
  │
  ▼
2. 三级位移匹配：粗筛(1D均值 Top-60) → 中筛(8列组 Top-12) → 精筛(原始RGB 88%截尾L1)
   └─ 失配兜底：横向偏移 dx∈[-24..24] (抗行号栏加宽) / 反向偏移 ScrolledUp(up_rows)
  │
  ▼
3. 自适应自动滚动状态机 (AutoScrollPlanner)
   └─ 扣除固定栏可滚高度 → 滚轮倍率 EMA 校准 → 微步长注入 → 动态等帧稳定 → 小步回退重对齐
  │
  ▼
4. 稳定行流式排水 (drain_stable_rows) → 后台异步写盘线程 (StreamingSegmenter)
   └─ 不限制 / 按高度 / 按页数(A4/屏高/自定义) / 按文件大小(二分控体积) + 智能空白缝切分
  │
  ▼
输出：有序分段 PNG (scrollshot_001.png ...) / 流式多页 PDF (scrollshot.pdf) / capture.log
```

## 项目结构

```text
scrollshot/
├── Cargo.toml
├── crates/
│   ├── scrollshot-core/       # 纯 Rust 核心引擎（无平台依赖，完整单测）
│   │   ├── src/frame.rs       # 帧结构、量化特征、横向偏移采样与快速指纹
│   │   ├── src/stitcher.rs    # 三级匹配、固定栏分离、横向兜底与流式排水
│   │   ├── src/planner.rs     # 自适应自动滚动状态机与滚动节奏控制
│   │   ├── src/segmenter.rs   # 流式分段引擎、页数换算与空白缝寻切
│   │   └── src/export.rs      # PNG 编码器与纯 Rust 流式多页 PDF 写入器
│   ├── scrollshot-platform/   # macOS 适配层（objc2-screen-capture-kit + CoreGraphics）
│   └── scrollshot-app/        # 原生 eframe/egui 桌面端、框选遮罩与深色主题
├── resources/Info.plist       # macOS 应用元数据与权限描述
└── scripts/
    ├── setup-signing.sh       # 一次性创建本地自签名证书（保留 macOS 授权）
    └── package-app.sh         # 构建并签名生成 dist/ScrollShot.app
```

## 快速开始

环境要求：macOS 14+，Rust 1.80+（纯 Rust + Objective-C 运行时，不依赖 Xcode / Swift）。

```bash
# 1. 运行核心引擎测试（含 40,000+ px 流式拼接、表格斑马纹、行号栏加宽、按页/按大小分段、PDF 校验）
cargo test --workspace --release

# 2. 直接开发运行
cargo run --release -p scrollshot-app

# 3. 打包为 macOS 原生 .app（推荐先建一次本地签名证书，以后重打包无需反复重新授权）
./scripts/setup-signing.sh
./scripts/package-app.sh
open dist/ScrollShot.app
```

## macOS 权限说明

- **录屏权限**（必需）：`系统设置 → 隐私与安全性 → 录屏`
- **辅助功能权限**（仅「自动滚动」需要，纯手动滚动不需要）：`系统设置 → 隐私与安全性 → 辅助功能`
- 运行一次 `./scripts/setup-signing.sh` 后，会在当前用户登录钥匙串生成本地签名证书 `ScrollShot Local Dev`，后续每次执行 `./scripts/package-app.sh` 都会沿用同一签名身份，系统授权自动保留。

## License

[MIT](LICENSE)
