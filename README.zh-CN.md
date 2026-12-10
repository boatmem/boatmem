# BoatMem（舟忆 · `boatmem`）

<p>
  <a href="README.md">English</a> | <strong>简体中文</strong>
</p>

> **18 MB 单文件 Rust 二进制 · 0-LLM 写入 · 单文件 SQLite ACID 账本 · 零 Docker/GPU · 离线可验证的双时态 AI Agent 记忆内核。**

`boatmem` 将零散的 AI 对话历史、Markdown 笔记、会议纪要与决策记录沉淀为**可离线核验的规范事件账本**（`ledger.db`），搭配**可随时销毁重建的检索与认知索引**（`search.db`、`cortex.db`），通过 CLI、stdio MCP 与本地只读 Web 工作台提供服务。

---

## 为什么做 BoatMem？

多数 AI 记忆方案需要拉起 Docker + PostgreSQL + 图数据库 + 重型写入端 LLM 抽取，且随历史增长依然会出现摘要漂移、讨论覆盖正式决策、或删除记录重新复活的问题。

| 维度 | 常见 RAG / 重图谱记忆方案 | **BoatMem (`v0.1.0`)** |
| --- | --- | --- |
| **部署体积与依赖** | Docker + Postgres / Neo4j / Redis / Python | **单个 `18 MB` Rust 二进制** + 内嵌 SQLite/FTS5 |
| **写入端 LLM 成本** | 高（每轮调用 LLM 抽事实、建图或总结） | **`0` Token 写入**（确定性账本 + 可重建索引） |
| **证据与可审计性** | 抽象摘要覆盖原话，难以回溯真伪 | **原件字节锚点**（`revision_id` + UTF-8 偏移 + `quote_sha256`） |
| **双时态查询** | 单时间轴或原地覆盖 | **严格 `as_of(valid_at, known_at)`** 单调 `tx_seq` 回放 |
| **硬遗忘防复活** | 重新导入或重建索引后旧内容复活 | **ChaCha20-Poly1305 密钥销毁** + 不可逆遗忘屏障 |
| **离线核验** | 依赖在线数据库，无法独立验真 | **`boatmem verify`** 离线核验导出包与 Merkle 链 |

---

## 架构一览

```mermaid
flowchart LR
    S["输入源<br/>Claude Code · Codex · ChatGPT<br/>Obsidian · JSONL 管道 · 快速剪藏"] --> L["不可变左脑（真值层）<br/>ledger.db (SQLite ACID · Schema v5)<br/>原始修订 · 字节锚点 · 正式裁决 · 遗忘回执"]
    L -->|随时可重建| I["可销毁右脑（索引层）<br/>search.db (FTS5 + 向量)<br/>cortex.db (事件树 + 高嗅觉指针)"]
    L --> C["离线编译与核验<br/>确定性专题档案 · 专题切片导出包"]
    I --> O["消费入口<br/>CLI · stdio MCP (--profile agent) · 本地 Web 工作台"]
    L --> O
```

- 删除 `search.db` 或 `cortex.db` 不会丢失任何规范记忆，均可从 `ledger.db` 确定性重建；
- LLM 与外部 Agent 只能读取带原件依据的证据或提交待审提案，不能静默覆盖正式决策。

---

## 公开评测成绩（`v0.1.0`）

### 1. 纯 0-LLM 检索召回（与 Reader 模型完全无关 · 零 LLM 费用）

直接基于 `v0.1.0` 冻结内核实测（`0` 次写入 LLM 调用、`0` 报错，任何人可在同口径下复现）：

| 基准与检索轨 | 题量 | Hit@1 | Hit@5 | Hit@10 | Strict R@5 | Strict R@10 | All@5 | **All@10** | MRR@10 | 延迟 `p50 / p95` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **LongMemEval-S** (`facts_hybrid`，无重排) | 470 | 92.13% | 99.15% | **99.79%** | 96.41% | 98.95% | 91.70% | **97.45%** | 0.9511 | **94.3 / 109.5 ms** |
| **LongMemEval-S** (`native_fused_rerank32`) | 470 | **95.74%** | **99.79%** | **99.79%** | **97.57%** | **99.05%** | **93.62%** | **97.66%** | **0.9755** | 2,689.6 / 3,720.0 ms |
| **LoCoMo-10** (`session_fused`，无重排) | 1,536 | 74.80% | **93.75%** | **97.59%** | 87.55% | **93.86%** | 81.71% | **89.13%** | 0.8300 | **131.7 / 173.7 ms** |
| ↳ LoCoMo-10 轮次级 (`dia_fused`，无重排) | 1,536 | 17.51% | 50.39% | 70.64% | 44.20% | 63.45% | 39.26% | 57.75% | 0.3087 | 131.7 / 173.7 ms |

### 2. Tier 1 公开端到端基准（5,157 / 5,157 题 · 0 报错 · 纯 0-LLM 写入）

写入阶段 **0 次 LLM 调用**（`tencent/WeMM-Embedding-2B` + `Qwen/Qwen3-Reranker-0.6B` + 确定性 `cortex.db`）：

| 基准与子项 | 题量 | 严口径单裁判 (`grok-4.7`) | **正式终审成绩** | 盲测与纯净度验证 |
| --- | ---: | ---: | ---: | --- |
| **LongMemEval-S** | 500 | **90.00%** | **92.00%** (`460/500`，三裁判) | 未见 458 题盲测 **91.92%**（零过拟合）；`assistant` **100.0%**、`knowledge-update` **98.7%** |
| **LoCoMo-10（全 Cat 1–5）** | 1,986 | **82.07%** | **86.51%** (`1,718/1,986`，三裁判) | 未见 `conv_1..9` (1,787 题) **86.40%**；Cat 5 对抗弃权 **91.70%**（确定性精确弃权 **90.81%**） |
| ↳ LoCoMo-10 Cat 1–4 | 1,540 | **79.42%** | **85.00%** (`1,309/1,540`，三裁判) | 未见 `conv_1..9` Cat 1–4 **84.87%** |
| **MemoryAgentBench（全量 2,671 题）** | **2,671** | — | **四柱宏均 67.98%** | 四柱 100% 纯净，零针对性特判 |
| ↳ 论文同口径 2,071 题（CR 仅 `262k`） | 2,071 | — | **64.57%** (`R@5`) / **65.61%** (`R@10`) | 14 源论文对齐口径（`CR-262k`: **70.50%**，`SH 97.0%` / `MH 44.0%`） |
| ↳ 准确召回 (AR) | 1,000 | — | **87.47%** | `ruler_qa1` **94.0%** · `ruler_qa2` **77.0%** · `lme_s*` **85.67%** · `eventqa` **93.2%** |
| ↳ 冲突消解 (CR, `6k`–`262k`) | 800 | — | **84.13%** Sub-EM (`84.00%` EM) | 单跳 **98.25%** · 多跳 **70.00%**（`262k`: `SH 97%` / `MH 44%`）· `ret_p50 = 19.1 ms` |
| ↳ 长程理解 (LRU) | 171 | — | **45.46%** | `detective_qa` **57.75%** (`71/71`) · `infbench_sum` **33.17%** (`100/100`，Fluency **97.0%**) |
| ↳ 测试时学习 (TTL) | 700 | — | **54.86%** | 5 项 ICL MCC **91.80%** · ReDial `R@5` **17.92%** (`R@10` **26.17%**) |

> **Reader 模型影响与公平性说明**：表 2 端到端 QA 使用前沿推理 Reader（`gpt-6.2-sol`）及异构三裁判裁决（`grok-4.7` + `gpt-6.2-astra` + 争议题盲审 `gemini-4-neon`）。Reader 强弱对端到端得分影响显著，与早年 `gpt-4o-mini` / `gpt-4.1-mini` 文献基线横向对比时请注意口径差异。表 1 纯检索指标 100% 不依赖 Reader，基于同一 `v0.1.0` 冻结内核实测。公开评测复现脚本正在独立整理发布，下方合成验收测试可直接本地一键跑通。

---

## 3 分钟上手（零 GPU）

```sh
# 1. 下载经 SHA-256 校验的预编译二进制（macOS / Linux）
curl -fsSL https://raw.githubusercontent.com/boatmem/boatmem/main/scripts/install.sh | sh

# 或从源码编译（Rust 2024 edition）
cargo build --release --locked

# 2. 初始化 ~/.boatmem（自动探测本机 Ollama 或 OPENAI_API_KEY；无配置时自动退回纯 CPU 词面检索）
boatmem setup --add-dir ~/ObsidianVault

# 3. 导入历史 AI 会话或随手记一条决定
boatmem import-sessions --db ~/.boatmem/ledger.db --format claude-code --path ~/.claude/projects
boatmem import-sessions --db ~/.boatmem/ledger.db --format codex --path ~/.codex/sessions
boatmem import-sessions --db ~/.boatmem/ledger.db --format chatgpt --path ./conversations.json
boatmem clip --db ~/.boatmem/ledger.db --title "API timeout" --topic backend --text "Approved 30s default request timeout."
boatmem sync --config ~/.boatmem/config.json

# 4. 一键接入 Claude Code / Codex / Cursor / Claude Desktop（加 --write 带 .bak 备份写入）
boatmem connect claude-code --db ~/.boatmem/ledger.db
boatmem doctor --db ~/.boatmem/ledger.db
```

### 本地一键复现双时态合成验收测试

```sh
cargo build --locked -p boatmem
run_dir="$(mktemp -d)"
./target/debug/boatmem demo-trap --dir "$run_dir"
./target/debug/boatmem verify "$run_dir/bundle"
cargo test --locked -p boatmem --test acceptance
```

---

## 硬件要求与三档运行模式

| 运行档位 | 硬件要求 | 外部依赖 | 适用场景 |
| --- | --- | --- | --- |
| **Tier 0 · 纯 CPU 词面（默认）** | **任意 64 位 CPU、`< 100 MB` 内存、0 GPU** | 无（`18 MB` 单文件 + 内嵌 SQLite FTS5） | 断网环境、老旧设备、低配 VPS、精确原话与双时态查证 |
| **Tier 1 · 本机 Ollama 混合** | **16 GB 内存普通电脑（无需独显）** | 本机 Ollama（`ollama pull bge-m3`） | 数据 100% 不出本机，兼顾语义同义召回 |
| **Tier 2 · 云端 API / 满血重排** | 接云端 API：**0 本地显卡** · 自建 `2B + 0.6B`：**6–8 GB 显存/统一内存** | 任意 OpenAI 兼容 `/v1/embeddings` 与 `/v1/rerank` | 达到 `v0.1.0` 公开榜单满血检索精度 |

GitHub Release 直接提供 **macOS（Apple Silicon / Intel）**、**Linux（x86_64 / aarch64）** 与 **Windows（x86_64）** 预编译包。

---

## 文档与进阶参考

- **[CLI、MCP、Web 工作台与硬遗忘完整参考](docs/REFERENCE.md)** — JSONL 管道导入、向量参数、三档 MCP 权限隔离、`--overlay-dir` 规格、`/api/workbench/*` 路由、`seal-topic` 与 `hard-forget` / `verify-db`。
- **[代码结构与版本体系指南](docs/README.md)** — 6-crate 目录说明、SemVer 与 `Ledger Schema v5` 分离规范，以及 `RFC-0001`–`RFC-0009` 设计归档。
- **[兼容性承诺](docs/COMPATIBILITY.md)** — `Ledger Schema v1–v5` 离线核验与非破坏演进边界。
- **[集成示例](examples/)** — Screenpipe（`ingest_screenpipe.py`）与 Git 日志（`ingest_git_log.py`）管道桥接脚本。

---

## 已知局限与路线图（`v0.1.5` → `v0.2.0`）

- **`v0.1.0` 已知局限**：
  - 无条件 32 候选重排（`native_fused_rerank32`）约增加 2.6s 延迟（无重排 `facts_hybrid` 为 `94 ms`）；
  - 超长单文档 / 超大事件库（`MAB` `detective_qa` / `eventqa_full`）存在高尾延迟；
  - LoCoMo 轮次级召回（`dia_fused All@10 = 57.75%`）与 `LME-S` 跨会话打包仍有优化空间；
  - 中文公开基准（`PerLTQA-ZH`）、平价 Reader 对照、`LongMemEval-M`、`BEAM 1M/10M` 与公开复测脚本排在下一波补齐。
- **`v0.1.5`**：置信度门控重排（简单题 `<80 ms` 快车道）、`exclude_sessions` 无重复翻页、轻量确定性实体图（`PPR`）、大库尾延迟消除，以及 Tier 0/1 与轻量 Reader 对照表。
- **`v0.2.0`**：可选能力隔离的异步反思轨（`RFC-0008`）与原生多模态原件直达（音频毫秒区间、PDF `bbox`、视觉向量、加密原件库与两跳 MCP 证据核验）。

---

## 许可协议与治理

BoatMem 采用 **双协议授权**：

- **开源协议（[GNU AGPL-3.0-only](LICENSE)）**：个人使用、学术研究、评估测试及 AGPL-3.0 兼容开源项目完全免费。
- **商业授权（[COMMERCIAL.md](COMMERCIAL.md)）**：如需集成进闭源商业产品，或在免除 AGPL-3.0 源码披露义务的前提下提供商业托管云 / SaaS 服务，请联系 `aboat0625@gmail.com` 获取商业授权。

另见：[TRADEMARKS.md](TRADEMARKS.md)、[CONTRIBUTING.md](CONTRIBUTING.md)（双协议 CLA 政策）、[SECURITY.md](SECURITY.md) 与 [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt)。
