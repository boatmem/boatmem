<div align="center">

# BoatMem（舟忆）

**公开披露检索 SOTA（LongMemEval-S `Hit@1 95.74%` · `Strict R@10 99.05%` · `All@10 97.66%` · `MRR@10 0.9755` 四项公开第 1）——单个 18 MB Rust 二进制。**  
离线可验证的双时态 AI Agent 记忆内核 · 0 写入 LLM Token · 零 Docker、零 GPU 即可运行。

<p>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0%20%2B%20Commercial-blue.svg" alt="License: AGPL-3.0 + Commercial"></a>
  <a href="https://github.com/boatmem/boatmem/releases"><img src="https://img.shields.io/badge/release-v0.1.0-16a34a.svg" alt="Release v0.1.0"></a>
  <img src="https://img.shields.io/badge/LME--S%20retrieval-%231%20reported%20(97.66%25%20All%4010)-0d9488.svg" alt="LME-S Retrieval #1 Reported">
  <img src="https://img.shields.io/badge/binary-18%20MB%20Rust-orange.svg" alt="18 MB Rust Binary">
  <img src="https://img.shields.io/badge/MCP-Claude%20Code%20%7C%20Codex%20%7C%20Cursor-6366f1.svg" alt="MCP Compatible">
</p>

<p>
  <a href="README.md">English</a> · <strong>简体中文</strong> · <a href="docs/REFERENCE.md">CLI 与 Web 手册</a> · <a href="docs/README.md">代码架构与 RFC</a> · <a href="COMMERCIAL.md">商业授权</a>
</p>

<br/>

<img src="docs/assets/benchmark-card.svg" alt="BoatMem v0.1.0 纯 0-LLM 写入评测总览" width="100%"/>

</div>

---

## BoatMem 解决什么真实痛点？

想象一个非常普通的开发周：

> **周一**：你跟 Claude Code 说「先按 500 req/s 草拟接口限流」。  
> **周二**：压测 p99 飙升，你拍板「正式上线限流定为 300 req/s」。  
> **周五**：重新导入一份旧聊天归档，再问 Agent：「正式限流到底定多少？周四那天我们当时知道的是什么？」

常见 AI 记忆层会把两段话揉成失真摘要、把 `500` 和 `300` 混在一起、让删掉的记忆重新复活，还要你拉起 Docker + Postgres + Neo4j + 持续烧写入端 LLM API 费用。

| 常见 AI 记忆方案的痛点 | **BoatMem (`v0.1.0`) 的解法** |
| --- | --- |
| Docker + Postgres / Neo4j / Redis 多库易漂移 | **单个 `18 MB` Rust 二进制** + 内嵌 SQLite/FTS5（Tier 0 `< 100 MB` 内存） |
| 写入端每轮调 LLM 抽事实、建图、烧 Token | **`0` 写入 LLM Token** — 确定性账本 + 可随时重建的索引 |
| 抽象摘要静默覆盖正式决策 | **原件字节锚点**（`revision_id` + UTF-8 偏移 + `quote_sha256`） |
| 单时间戳原地覆盖，无法回溯认知视角 | **严格双时态回放** `as_of(valid_at, known_at)`（单调 `tx_seq`） |
| 删除的记忆在重导或重建后死灰复燃 | **ChaCha20-Poly1305 硬遗忘** 密钥销毁回执 + 防复活屏障 |
| 离开在线数据库无法验真 | **`boatmem verify`** 在任意干净机器上离线核验导出包与 Merkle 链 |

---

## 3 行命令上手（零 GPU）

```sh
# 1. 下载经 SHA-256 校验的预编译二进制（macOS / Linux）
curl -fsSL https://raw.githubusercontent.com/boatmem/boatmem/main/scripts/install.sh | sh

# 2. 初始化 ~/.boatmem 并一键接入 Claude Code（也支持 codex / cursor / claude-desktop）
boatmem setup && boatmem connect claude-code --db ~/.boatmem/ledger.db --write

# 3. 启动内置本地只读 Web 工作台（浏览器打开 http://localhost:8787）
boatmem web --db ~/.boatmem/ledger.db --read-only
```

<details>
<summary><strong>导入历史会话（Claude Code / Codex / ChatGPT / Obsidian）、源码编译与本地离线验收</strong></summary>

```sh
# 导入本地会话或随手记一条决定
boatmem import-sessions --db ~/.boatmem/ledger.db --format claude-code --path ~/.claude/projects
boatmem import-sessions --db ~/.boatmem/ledger.db --format codex --path ~/.codex/sessions
boatmem import-sessions --db ~/.boatmem/ledger.db --format chatgpt --path ./conversations.json
boatmem import-sessions --db ~/.boatmem/ledger.db --format claude-export --path ./claude-conversations.json
boatmem setup --add-dir ~/ObsidianVault
boatmem clip --db ~/.boatmem/ledger.db --title "API timeout" --topic backend --text "Approved 30s default request timeout."
boatmem sync --config ~/.boatmem/config.json
boatmem doctor --db ~/.boatmem/ledger.db

# 从源码编译（Rust 2024 edition）并运行双时态合成验收测试
cargo build --release --locked
run_dir="$(mktemp -d)"
./target/release/boatmem demo-trap --dir "$run_dir"
./target/release/boatmem verify "$run_dir/bundle"
cargo test --locked -p boatmem --test acceptance
```

</details>

<br/>

<div align="center">
  <img src="docs/assets/workbench-preview.png" alt="BoatMem 本地只读 Web 工作台实景图" width="100%"/>
  <p><sub>内置本地只读 Web 工作台（<code>boatmem web --read-only</code>，全合成数据运行）——时间线、专题维基、人物视图、⌘K 原文证据检索与账本审计，全程零外网请求。</sub></p>
</div>

---

## 公开评测成绩（`v0.1.0` · 纯检索 SOTA 与 5,657 题三英一中端到端）

### 1. 纯 0-LLM 检索横向榜单 — LongMemEval-S 四项指标公开第 1（100% 不依赖 Reader）

端到端问答得分受 Reader 模型强弱影响，而**纯检索召回与 Reader 完全无关**。在目前公开披露完整检索明细的系统中（**LongMemEval-S 470 道有证据题，Session 级**），BoatMem 在 **0 次写入 LLM 调用**下拿下 **`Hit@1`、`Strict R@10`、`All@10`、`MRR@10` 四项公开第 1**，并列 `Hit@5 / Hit@10` 榜首：

| 系统（公开完整检索明细） | 写入 LLM | Hit@1 | Hit@5 | Strict R@5 | Strict R@10 | All@5 | **All@10** | **MRR@10** | 延迟 p50 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **BoatMem `v0.1.0` (`native_fused_rerank32`)** | **0-LLM** | **95.74%** | **99.79%** | 97.57% | **99.05%** | 93.62% | **97.66%** | **0.9755** | 2,690 ms |
| **BoatMem `v0.1.0` (`facts_hybrid`，无重排)** | **0-LLM** | 92.13% | 99.15% | 96.41% | 98.95% | 91.70% | 97.45% | 0.9511 | **94.3 ms** |
| Recallium *(2026 公开检索标杆)* | — | 95.4% | **99.8%** | **98.3%** | 98.6% | **96.0%** | 96.8% | 0.972 | — |
| MemHouse 2.0 *(CPU 33M，无 LLM)* | 0-LLM | — | 99.1% | — | — | 91.7% | 97.2% | — | **37 ms** |
| Agent-Memory-Hub *(2026)* | — | — | — | 97.4% | 98.4% | — | — | 0.9129 | — |
| BM25 生产基线 | 0-LLM | — | 96.2% | — | — | 84.7% | — | — | — |

> 即使**关闭重排**走 **`94.3 ms` p50** 快轨（`facts_hybrid`），BoatMem 的全证据找齐率 **`All@10 = 97.45%`** 依然压过 Recallium（`96.8%`）与 MemHouse 2.0（`97.2%`）。  
> - **LoCoMo-10（1,536 道有证据题，Session 级）**：`session_fused` 达到 **`Hit@5 93.75%` · `All@5 81.71%` · `All@10 89.13%`**（`131.7 ms` p50，全面领先 MemHouse 2.0 的 `90.1% / 78.8% / 87.6%`）。  
> - **中文公开基准 `PerLTQA-ZH`（8,593 题 · 141 角色 · 0-LLM）**：纯 CPU 词面（**Tier 0，零显卡、零向量模型**）即达 **`Hit@5 92.87%` · `Hit@10 94.43%`**、仅 **`2.75 ms` p50**（已超过 PerLTQA 论文 Table 5 的 BM25 `89.5%` 与 DPR `91.9%`）；混合检索（`WeMM-2B`）达 **`Hit@10 96.03%`**、仅 **`3.45 ms` p50**（`social_relationship 99.67%`、`events 97.82%`）；500 题分层抽样开重排后 **`Hit@5 = 94.00%` · `Hit@10 = 96.80%`**。

### 2. Tier 1 三英一中公开端到端基准（5,657 / 5,657 题 · 0 报错 · 0-LLM 写入）

| 基准项目 | 题量 | **核心成绩** | 关键验证点 |
| --- | ---: | ---: | --- |
| **LongMemEval-S（英文）** | 500 | **92.00%** (`460/500`，三裁判) | 未见 458 题盲测 **91.92%**（零过拟合）· 严口径单裁判 `grok-4.7` **90.00%** |
| **PerLTQA-ZH（中文 · 分层抽样）** | 500 | **89.00%** (`445/500`，三裁判) | Wilson 95% CI `[85.95%, 91.45%]` · 官方严格子串 **MAR `73.86%`** · `events` **92.75%**、`dialogues` **87.27%** |
| **LoCoMo-10（英文 · 全 Cat 1–5）** | 1,986 | **86.51%** (`1,718/1,986`，三裁判) | Cat 5 对抗弃权 **91.70%**（确定性弃权 `90.81%`）· Cat 1–4 **85.00%** · 未见盲测 **86.40%** |
| **MemoryAgentBench（英文 · 全四柱）** | 2,671 | **AR `87.47%`** · **CR `84.13%`** | 全量 2,671 题宏均 **67.98%** · 论文同口径 2,071 题 **64.57% (`R@5`) / 65.61% (`R@10`)** · 零特判 |

<details>
<summary><strong>展开完整 11 列纯检索明细、MemoryAgentBench 四柱细表与 Reader 公平性说明</strong></summary>

#### 纯 0-LLM 检索召回（与 Reader 无关 · 同一 `v0.1.0` 冻结内核）

| 基准与检索轨 | 题量 | Hit@1 | Hit@5 | Hit@10 | Strict R@5 | Strict R@10 | All@5 | **All@10** | MRR@10 | 延迟 `p50 / p95` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **LongMemEval-S** (`facts_hybrid`，无重排) | 470 | 92.13% | 99.15% | **99.79%** | 96.41% | 98.95% | 91.70% | **97.45%** | 0.9511 | **94.3 / 109.5 ms** |
| **LongMemEval-S** (`native_fused_rerank32`) | 470 | **95.74%** | **99.79%** | **99.79%** | **97.57%** | **99.05%** | **93.62%** | **97.66%** | **0.9755** | 2,689.6 / 3,720.0 ms |
| **LoCoMo-10** (`session_fused`，无重排) | 1,536 | 74.80% | **93.75%** | **97.59%** | 87.55% | **93.86%** | 81.71% | **89.13%** | 0.8300 | **131.7 / 173.7 ms** |
| ↳ LoCoMo-10 轮次级 (`dia_fused`，无重排) | 1,536 | 17.51% | 50.39% | 70.64% | 44.20% | 63.45% | 39.26% | 57.75% | 0.3087 | 131.7 / 173.7 ms |

#### 中文公开检索基准：`PerLTQA-ZH`（8,593 题 · 141 角色 · 7,521 条记忆 · 0-LLM）

| 切分与模式 | 题量 | Hit@1 | Hit@5 | **Hit@10** | MRR@10 | NDCG@5 | 延迟 `p50 / p95` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **官方分角色（Per-Protagonist）** `Tier 0` 纯 CPU FTS5 | 8,593 | **69.86%** | **92.87%** | 94.43% | **0.8007** | **0.8317** | **2.75 / 3.28 ms** |
| **官方分角色（Per-Protagonist）** Hybrid `WeMM-2B` | 8,593 | 61.32% | 92.26% | **96.03%** | 0.7469 | 0.7876 | **3.45 / 4.10 ms** |
| **全 141 角色合库高压（Global Hard）** `Tier 0` 纯 CPU FTS5 | 8,593 | **64.04%** | **88.56%** | **91.47%** | **0.7475** | **0.7795** | **43.4 / 117.4 ms** |
| **全 141 角色合库高压（Global Hard）** Hybrid `WeMM-2B` | 8,593 | 54.92% | 85.42% | 90.79% | 0.6803 | 0.7188 | 46.0 / 121.5 ms |

#### 中文端到端 QA 细表：`PerLTQA-ZH`（500 题分层 · 0-LLM 写入 · 三裁判盲审）

| 记忆类型 | 题量 | Rerank Hit@5 | Rerank Hit@10 | 官方 MAR | J1 (`grok-4.7`) | J2 (`gpt-6.2-astra`) | **三裁判终分** |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `events`（事件） | 262 | **95.42%** | **97.71%** | **78.25%** | 85.88% | 91.98% | **92.75%** (`243/262`) |
| `dialogues`（对话） | 165 | **95.76%** | **96.36%** | 73.57% | 84.24% | 84.85% | **87.27%** (`144/165`) |
| `social_relationship`（社交关系） | 52 | **98.08%** | **100.00%** | 59.46% | 76.92% | 86.54% | **82.69%** (`43/52`) |
| `profile`（基础画像） | 21 | 52.38% | 80.95% | 57.14% | 66.67% | 71.43% | **71.43%** (`15/21`) |
| **总计** | **500** | **94.00%** | **96.80%** | **73.86%** | **83.60%** | **88.20%** | **89.00%** (`445/500`, `κ=0.712`) |

#### Tier 1 端到端完整细表（`tencent/WeMM-Embedding-2B` + `Qwen/Qwen3-Reranker-0.6B` + 确定性 `cortex.db`）

| 基准与子项 | 题量 | 严口径单裁判 (`grok-4.7`) | **正式终审成绩** | 盲测与纯净度验证 |
| --- | ---: | ---: | ---: | --- |
| **LongMemEval-S** | 500 | **90.00%** | **92.00%** (`460/500`，三裁判) | 未见 458 题 **91.92%**；`assistant` **100.0%**、`knowledge-update` **98.7%** |
| **LoCoMo-10（全 Cat 1–5）** | 1,986 | **82.07%** | **86.51%** (`1,718/1,986`，三裁判) | 未见 `conv_1..9` **86.40%**；Cat 5 对抗 **91.70%**（确定性弃权 **90.81%**） |
| ↳ LoCoMo-10 Cat 1–4 | 1,540 | **79.42%** | **85.00%** (`1,309/1,540`，三裁判) | 未见 `conv_1..9` Cat 1–4 **84.87%** |
| **MemoryAgentBench（全量 2,671 题）** | **2,671** | — | **四柱宏均 67.98%** | 四柱 100% 纯净，零针对性特判 |
| ↳ 论文同口径 2,071 题（CR 仅 `262k`） | 2,071 | — | **64.57%** (`R@5`) / **65.61%** (`R@10`) | 14 源论文对齐口径（`CR-262k`: **70.50%**，`SH 97.0%` / `MH 44.0%`） |
| ↳ 准确召回 (AR) | 1,000 | — | **87.47%** | `ruler_qa1` **94.0%** · `ruler_qa2` **77.0%** · `lme_s*` **85.67%** · `eventqa` **93.2%** |
| ↳ 冲突消解 (CR, `6k`–`262k`) | 800 | — | **84.13%** Sub-EM (`84.00%` EM) | 单跳 **98.25%** · 多跳 **70.00%**（`262k`: `SH 97%` / `MH 44%`）· `ret_p50 = 19.1 ms` |
| ↳ 长程理解 (LRU) | 171 | — | **45.46%** | `detective_qa` **57.75%** (`71/71`) · `infbench_sum` **33.17%** (`100/100`，Fluency **97.0%**) |
| ↳ 测试时学习 (TTL) | 700 | — | **54.86%** | 5 项 ICL MCC **91.80%** · ReDial `R@5` **17.92%** (`R@10` **26.17%**) |

> **Reader 模型影响与公平性说明**：端到端 QA 使用前沿推理 Reader（`gpt-6.2-sol`）与异构三裁判裁决（`grok-4.7` + `gpt-6.2-astra` + 争议题盲审 `gemini-4-neon`）。Reader 强弱对端到端得分影响显著，与 `gpt-4o-mini` / `gpt-4.1-mini` 文献基线横向对比时请注意口径差异。纯 0-LLM 检索指标 100% 不依赖 Reader。公开评测复现脚本正在独立打包发布。

</details>

---

## 硬件要求与架构一览

| 运行档位 | 硬件要求 | 外部依赖 | 适用场景 |
| --- | --- | --- | --- |
| **Tier 0 · 纯 CPU 词面（默认）** | **任意 64 位 CPU、`< 100 MB` 内存、0 GPU** | 无（`18 MB` 单文件 + 内嵌 SQLite FTS5） | 断网环境、老旧设备、低配 VPS、精确原话与双时态查证 |
| **Tier 1 · 本机 Ollama 混合** | **16 GB 内存普通电脑（无需独显）** | 本机 Ollama（`ollama pull bge-m3`） | 数据 100% 不出本机，兼顾语义同义召回 |
| **Tier 2 · 云端 API / 满血重排** | 接云端 API：**0 本地显卡** · 自建 `2B+0.6B`：**6–8 GB 显存/内存** | 任意 OpenAI 兼容 `/v1/embeddings` 与 `/v1/rerank` | 达到 `v0.1.0` 公开榜单满血检索精度 |

```mermaid
flowchart LR
    S["输入源<br/>Claude Code · Codex · ChatGPT<br/>Obsidian · JSONL 管道 · 快速剪藏"] --> L["不可变左脑（真值层）<br/>ledger.db (SQLite ACID · Schema v5)<br/>原始修订 · 字节锚点 · 正式裁决 · 遗忘回执"]
    L -->|随时可重建| I["可销毁右脑（索引层）<br/>search.db (FTS5 + 向量)<br/>cortex.db (事件树 + 高嗅觉指针)"]
    L --> C["离线编译与核验<br/>确定性专题档案 · 专题切片导出包"]
    I --> O["消费入口<br/>CLI · stdio MCP (--profile agent) · 本地 Web 工作台"]
    L --> O
```

---

## 文档、已知局限与路线图

- **进阶文档**：[CLI / MCP / Web 与硬遗忘完整手册](docs/REFERENCE.md) · [6-Crate 代码架构与 RFC 归档 (`RFC-0001`–`0009`)](docs/README.md) · [Schema 兼容性承诺 (`v1–v5`)](docs/COMPATIBILITY.md) · [管道集成示例](examples/)
- **`v0.1.0` 已知局限**：无条件 32 候选重排约增加 2.6s 延迟（无重排仅 `94 ms`）；超长单文档库存在尾延迟；LoCoMo 轮次级召回（`dia_fused All@10 = 57.75%`）与 `PerLTQA-ZH` 极短人物档案卡（`Hit@5 52.38%`）仍有提升空间（计划通过固定 `pinned_profile` 槽位补齐）；轻量 Reader 对照与公开复测脚本排在下一波补齐。
- **`v0.1.5`**：置信度门控重排（`<80 ms` p50 快车道）、`exclude_sessions` 无重复翻页、轻量确定性实体图（`PPR`）与大库尾延迟优化。
- **`v0.2.0`**：可选能力隔离异步反思（`RFC-0008`）与原生多模态原件直达（音频毫秒区间、PDF `bbox`、视觉向量、加密原件库与两跳 MCP 证据核验）。

---

## 致谢（Acknowledgements）

BoatMem 站在众多开源基建、论文作者与社区实践者的肩膀之上：

- **底层基建与开源模型**：[Rust](https://www.rust-lang.org/) 社区（`rusqlite`、`serde`、`clap`、`sha2`、`chacha20poly1305`、`zeroize`）、[SQLite 与 FTS5](https://www.sqlite.org/)、腾讯 [`WeMM-Embedding-2B`](https://huggingface.co/tencent/WeMM-Embedding-2B)、阿里 [`Qwen3-Reranker-0.6B`](https://huggingface.co/Qwen/Qwen3-Reranker-0.6B)、[Anthropic MCP](https://modelcontextprotocol.io/) 与 [Ollama](https://ollama.com/)。
- **公开评测标尺与透明同行**：[LongMemEval](https://arxiv.org/abs/2410.10813)、[LoCoMo](https://arxiv.org/abs/2402.17753)、[MemoryAgentBench](https://arxiv.org/abs/2507.05257) 与 [PerLTQA](https://aclanthology.org/2024.sighan-1.18/) 作者团队，以及大方公开纯检索成绩的同行（`Recallium`、`MemHouse 2.0`、`Agent-Memory-Hub`）。
- **关键论文与先行记忆项目**：帮我们立住架构红线的 **RAW-RAG**（`arXiv:2610.30755`）、DeepMind **LIMIT**（ICLR 2026）与 Meta **MemRSI**（`arXiv:2611.36706`），以及 `Nowledge Mem`、`Mem0`、`Graphiti`、`Letta`、`LongMemOS`、`EverMemOS`、`Hindsight` 等先行开源记忆项目与社区讨论。
- **AI 工程与 X 实战社区**：打造一线 AI 编程代理的工程师们，以及在 X 上无私分享真实工作流的创作者（包括以“妄想提示词 + 强实证”启发我们的土豆姐 Lauren Tan `@poteto`、数字生命卡兹克 `@Khazix0918`，以及众多公开拆解记忆系统与单机 SQLite 工程踩坑的开发者）。

---

## 许可协议

BoatMem 采用 **双协议授权**：

- **开源协议（[GNU AGPL-3.0-only](LICENSE)）**：个人使用、学术研究、评估测试及 AGPL-3.0 兼容开源项目完全免费。
- **商业授权（[COMMERCIAL.md](COMMERCIAL.md)）**：如需集成进闭源商业产品，或在免除 AGPL-3.0 源码披露义务的前提下提供商业托管云 / SaaS 服务，请联系 `aboat0625@gmail.com`。

另见：[TRADEMARKS.md](TRADEMARKS.md)、[CONTRIBUTING.md](CONTRIBUTING.md)（双协议 CLA 政策）、[SECURITY.md](SECURITY.md) 与 [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt)。
