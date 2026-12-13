# plan-view

即時檢視 pi-supervisor（`~/goal-driven-agent`） 一次執行的 `plan.md`。這是一個終端機介面（TUI），用 Rust、ratatui 和 crossterm 寫成。

- 最上面是整體執行狀況：計畫狀態、完成幾個任務、Worker 時間預算、分數，以及各狀態各幾個任務，佔 6 行。
- 接著照 stage 分段，每段有自己的完成數（`STAGE 02 ─── ▶ 0/4`）；stage 是照依賴深度分出來的，所以數字永遠和下面的任務一致。
- 每個任務一行：狀態符號、ID、標題、右邊狀態。執行中的任務預設展開，占最高視覺優先度（左邊一條琥珀色軌道）；已完成的任務收成一行。
- 展開後由上而下是：目前執行（機器、模型、思考強度、時間）、嘗試時間軸（每次誰跑、多久、為什麼失敗）、依賴、驗收指令、任務描述。
- 每 2 秒重讀一次檔案；重讀不會弄掉你的選取和展開狀態（用任務 ID 記，不是行號）。
- 最下面一行是引擎 journal 的最後一件事，例如誰被派到哪台機器、誰驗收失敗。
- 按 `e` 可以改 `plan.md`，改完會通知 Supervisor 接手新計畫。
- 按 `b` 可以問 Supervisor 旁支問題，不會打斷它正在做的事。

```
 SUPERVISOR / pv-demo                                                                     ● RUNNING
────────────────────────────────────────────────────────────────────────────────────────────────────
 Tasks   1/6  [██░░░░░░░░] 17%
 Budget  153/480m  [███░░░░░░░] 32%
 score   0.812 → 0.834  (+2.71%)
 ✓ 1 done   ▶ 1 running   ↻ 1 retrying   ✕ 1 failed   ○ 1 ready   ⊘ 1 blocked
 STAGE 01 ─────────────────────────────────────────────────────────────────────────────────── ✓ 1/1
  ✓ T1  建立專案骨架 [baseline]                                                                DONE
    └─ Result 0.812（已合併） · leon · 30m

 STAGE 02 ─────────────────────────────────────────────────────────────────────────────────── ▶ 0/4
▌ ▶ T2  換成梯度提升模型 [實驗]                                                             RUNNING
▌   gx10 · claude-opus-5-5 / max · Attempt 2
▌   Time      21/120m
▌   ATTEMPTS
▌   ├─ ✕ A1  leon · claude-opus-5-5 / high · 31/60m                                          FAILED
▌   │  verify failed: 2 tests failing
▌   │  npm test exited 1
▌   │
▌   └─ ▶ A2  gx10 · claude-opus-5-5 / max · 21/120m                                         RUNNING
▌   DEPENDENCIES
▌   ✓ T1
▌   VERIFY
▌   npm test
▌   OBJECTIVE
▌   把現有的線性模型換成 LightGBM，特徵工程沿用舊的管線，跑三次取平均，確認分數穩定高於 baseline。
  ○ T3  補 README                                                                             READY
  ↻ T5  特徵快取 [重構]                                                                    RETRYING
    └─ worker ended its turn with nothing committed
  ✕ T6  舊管線清理                                                                           FAILED
    └─ verify failed: 2 tests failing

 STAGE 03 ─────────────────────────────────────────────────────────────────────────────────── ○ 0/1
  ⊘ T4  整合測試                                                                            BLOCKED
    └─ Waiting for T2, T3
```

選取（鍵盤）和執行狀態（runtime）是兩件事，畫法也不同：選取是整行藍灰色背景（橫跨整個寬度），執行中是琥珀色符號、狀態字和左側軌道；兩個同時成立時，背景歸選取、琥珀色照樣留著。

只是看的話，plan-view 只讀檔案，不會改動任何執行中的東西。只有按 `e` 存檔時才會寫入 `plan.md`。

## 需要什麼

| 需要 | 用途 | 沒有的話 |
|---|---|---|
| Rust 工具鏈（`cargo`） | 編譯 | 無法編譯 |
| `git` | `e` 編輯時，合併你的修改和 Supervisor 同時寫入的內容 | 編輯當下 Supervisor 也改了 plan.md 的話，合併會失敗 |
| `pi-supervisor`（在 PATH 上） | `e` 存檔前檢查 plan.md（`pi-supervisor plan-check`）；`b` 問問題（`pi-supervisor btw`） | 只能看，不能編輯也不能問問題 |
| `hc`（herdr-core，在 PATH 上） | `e` 套用後，用 `hc send` 通知 Supervisor | 修改照樣套用，但 Supervisor 要等下次呼叫工具時才會讀到 |
| 支援滑鼠的終端機 | 點擊展開任務 | 改用 ↑↓ 和 Enter 操作 |

## 安裝

```bash
cd ~/plan-view
cargo build --release          # 產生 target/release/plan-view
# 或裝到 ~/.cargo/bin，從任何地方都能直接執行 plan-view：
cargo install --path .
```

## 使用

```bash
plan-view <plan.md> [--supervisor <hc terminal>]
```

- `<plan.md>`：要看的計畫，通常是 pi-supervisor 執行所在 repo 根目錄下的 `plan.md`。檔案還不存在也沒關係，畫面會顯示「等待 …」，檔案一出現就開始顯示。
- `--supervisor <hc terminal>`：Supervisor 所在的 hc 終端機名稱，例如 `shop-01`，可以用 `hc ls` 查到。有給的話，按 `e` 套用修改後會自動通知它；沒給的話，Supervisor 要等下次呼叫工具時才會讀到。

例如：

```bash
cd ~/my-project && pi-supervisor            # 在一個窗格啟動 Supervisor
plan-view ~/my-project/plan.md --supervisor my-project-supervisor   # 在另一個窗格看計畫
```

### 按鍵

| 按鍵 | 作用 |
|---|---|
| 滑鼠拖曳 | 選取可見文字，放開左鍵複製，按 `Esc` 清除反白 |
| 滑鼠左鍵點任務 | 展開或收合那個任務 |
| 滑鼠滾輪 | 捲動任務清單 |
| `↑` `↓`、`k` `j` | 選擇任務 |
| `Enter`、空白鍵 | 展開或收合選取的任務 |
| `g` | 跳到執行中的任務（有多個時每次跳下一個） |
| `a` / `c` | 全部展開 / 全部收合 |
| `s` | 開啟「調研／來源」，從選取任務與計畫規格回查引用 |
| `Enter`（選取 `survey`） | 進入調研報告。空白鍵仍可展開任務 |
| `?` | 顯示按鍵說明 |
| `e` | 用編輯器修改 `plan.md`，游標會停在選取的任務 |
| `b` | 問 Supervisor 一個問題 |
| `PgUp` / `PgDn` | 捲動問答面板 |
| `x` | 清除問答面板（所有問題都回答完才能清） |
| `Esc` | 收起問答面板；面板沒開時離開 |
| `q`、`Ctrl-C` | 離開 |

## 讀哪些檔案

plan-view 只讀三個檔案，都是 pi-supervisor 的引擎寫的，都放在 `plan.md` 所在的目錄：

- **`plan.md`**：任務清單（標題、狀態、依賴、驗收、描述），以及 `> …` 那幾行裡的分數和預算。
- **`.pi-supervisor/state.json`**：`attempts`（每次嘗試的機器、agent、模型、思考強度、時限、開始與結束時間、離線時間、結果和原因）、`tasks` 的 `attemptsUsed`、`counters.dispatches`、`baseline` / `best` / `head` 的分數，以及 `objective.metric`。沒有這個檔案時，就不會有嘗試、分數和預算。
- **候選**：`state.json` 的 `candidates` 是每個量到有效結果的實驗。展開實驗任務時會有 CANDIDATE 一段：晉升狀態（`★ Incumbent` 是目前主幹的結果；`Valid · not selected` 是有效但沒被選上；`Kept · promotion conflict` 是比主幹好但無法安全合併，候選保留；`Valid · awaiting comparison` 是還在等比較）、分數和它相對出發點與相對 incumbent 的差（正數代表比較好，不論指標方向）、從哪個候選或主幹出發、哪台機器和模型做的，以及為什麼沒晉升。收合時那一行也會先寫晉升狀態和分數。這些都不是失敗：失敗的嘗試只出現在 ATTEMPTS 時間軸。上方概況裡引擎寫的「候選（由好到差）」那行就是排名。
- **`.pi-supervisor/journal.jsonl`** 提供 `Last event` 和每次主幹更新的分數。完成任務的摘要會顯示 `Integration 0.314557 → 0.301296`，取同一評分協定下晉升前後的主幹分數。未晉升的候選若有出發分數，會顯示 `Base 0.373954 → 0.335751`。

執行時間照引擎的算法算：`endedAt - startedAt` 再扣掉機器失聯的時間（`offlineMs`、`offlineSince`），所以和預算那行、引擎自己報的數字一致。時間戳記壞掉（沒有開始時間、開始時間在未來、結束早於開始）時顯示 `--`，不會自己編一個數字；真的超時就照實顯示 `125/120m` 並標 `! OVER BUDGET`，不會壓回去。

### 看得懂的 plan.md 格式

plan.md 的格式由引擎的 `renderPlan` 決定（`goal-driven-agent/src/plan.mjs`）。欄位名稱用中文和舊版的英文都可以：

```markdown
# 計畫

[x] stage-1: T1 建立專案骨架
[ ] stage-2: T2、T3（1/2 完成）

> baseline 0.812 · 最佳 0.834

## 目標
...

## 任務

### T2 — 換成梯度提升模型

- 狀態: 執行中          （待辦 / 執行中 / 完成 / 失敗）
- 類型: experiment       （baseline / experiment 會在標題後加標記）
- 結果: positive（已合併）
- 依賴: T1
- 需合併: T1
- 需要: gpu
- agent: claude
- 難度: tough            （lightest / light / medium / tough，沒寫就當 medium）
- 驗收: `npm test`
- 備註: ...

任務描述（欄位之後的文字）……
```

- `[x] stage…`、`[ ] stage…` 這些 checklist 行**不採用**：stage 由 plan-view 照依賴深度自己分（和引擎的 `stagesOf` 一樣），所以 stage 的完成數不會和任務狀態打架。`> …` 的行則用來取分數、Worker 時間預算，其餘（例如回歸、未合併的實驗）用暗色顯示在上方。
- `## 任務`（或 `## Tasks`）底下的每個 `### <ID> — <標題>` 就是一個任務。
- 其他段落，例如目標、規格、指標，plan-view 不會顯示。

計畫與調研畫面的文字可用滑鼠拖曳選取，放開左鍵會複製選取範圍，包含選取的換行。剪貼簿內容透過 OSC 52 傳送。本機 macOS 的 Herdr 另使用 `pbcopy` 寫入剪貼簿。使用 tmux 時，請確認 `set-clipboard` 設為 `on`。

## 審查調研與引用（`s`）

按 `s` 看選取任務與計畫 `## 規格` 中可連結的 finding ID。選取 `survey` 按 Enter 可直接看報告。`1` / `2` / `3` 閱讀 Evidence、Verification、Comparison，`0` 看排版後的全文，`4` 回到計畫引用，`r` 看唯讀 Markdown 原文。`↑↓`、`j/k` 在標題、段落、清單項目、表格資料列和來源之間移動，`PgUp/PgDn` 或滾輪捲動長內容。Enter 跳到選取的 finding，`f` 可直接輸入 ID。`l` 列出選取項目或 finding 的來源連結。點擊有底線的連結，或選取後按 Enter，用預設瀏覽器開啟。也可拖曳網址後放開左鍵複製，Esc 返回上一頁。

審查頁顯示 `未產出`、`已合併可審查` 或 `無法讀取`。報告取自 `plan.md` 同一個 checkout 的 `refs/heads/psv/integration:research/survey.md`，畫面顯示 commit。每次開啟重新讀取版本。來源開啟只接受 HTTP(S)，透過 macOS 的 `open` 或 Linux 的 `xdg-open` 交給預設瀏覽器。GitHub permalink 保留原有行號 fragment。

Supervisor 可以繼續使用 Markdown。在 Evidence、Verification 或 Comparison 內使用唯一且穩定的 ID（例如 `### F-01 — 題名`，或表格的首欄 `F-01`），並在計畫規格、採納決策和任務說明引用同一個 ID。finding 可用 `Source`（索引、刊名或檔案）、`URL` / `DOI` / `arXiv`、`Accessed`、`Location`、`Evidence type` 標出各欄，也支援常見中文欄名。證據類型由報告填入，例如全文、僅摘要、僅書目、瀏覽操作、固定 commit 程式碼或未查證。舊報告仍可從原文分頁讀取。欄位沒有提供時會明示，所有查證程度以報告自述為準。

## 編輯 plan.md（`e`）

Supervisor 隨時可能在寫 `plan.md`，所以 plan-view 不會讓你直接改它，而是先改一份草稿，再合併回去：

1. 第一次按 `e` 時，把目前的 `plan.md` 複製成 `.pi-supervisor/plan.draft.md`（草稿），另存一份 `.pi-supervisor/plan.draft.base.md`（編輯前的版本），然後用 `$VISUAL`、`$EDITOR` 或 `vi` 開啟草稿。用 vi/vim/nvim/nano/hx/emacs/micro/kak 時，游標會跳到選取的任務。
2. 存檔離開後：
   - 草稿沒有改動：刪掉草稿，顯示「沒有變更」。
   - 這段期間 Supervisor 也改了 `plan.md`：用 `git merge-file` 把雙方的修改合併。有衝突時草稿裡會出現衝突標記，再按一次 `e` 解決後存檔即可。
3. 用 `pi-supervisor plan-check` 檢查合併結果，引擎讀不懂的話就不套用，並顯示原因。草稿會留著，按 `e` 修正。
4. 用原子操作寫回 `plan.md`（先寫暫存檔，再改名蓋過去），然後刪掉草稿。
5. 有給 `--supervisor` 的話，用 `hc send` 請 Supervisor 呼叫 `plan_read` 接手新計畫。

另外要注意：

- **已完成或執行中的任務改了也不會生效**，引擎會保留原樣。plan-view 套用時會列出這些任務，提醒你哪些修改被忽略。
- 草稿留在 `.pi-supervisor/` 裡，所以就算還不能套用（例如衝突沒解決），關掉 plan-view 修改也不會不見，下次按 `e` 會接著改同一份草稿。

## 問 Supervisor（`b`）

按 `b`，輸入問題後按 Enter。plan-view 會在 `plan.md` 所在的目錄背景執行 `pi-supervisor btw "<問題>"`：用 Supervisor 對話的一份副本來回答，**Supervisor 本身不會被打斷，也不會知道有人問過**。回答會出現在下方的問答面板。可以連續問好幾題，不用等前一題回答。

## 和 pi-supervisor 的 bench 腳本搭配

`goal-driven-agent/bench/{shop,deveval,mlebench}/herdr.sh` 開工作區時，會在 Supervisor 旁邊的窗格開 plan-view，並自動帶上 `--supervisor`。這些腳本依序這樣找 plan-view：

1. `$PLAN_VIEW_HOME`，沒設就用 `~/plan-view`：在那裡編譯。原始碼比執行檔新時會重新編譯，所以 `git pull` 後下次開工作區就會用到新版。
2. 上面的資料夾不存在時，用 PATH 上的 `plan-view`（例如用 `cargo install` 裝的）。
3. 兩者都沒有時，改用 `goal-driven-agent/bench/plan-view.sh`：一個只能看的 shell 版本。

## 疑難排解

- **畫面一直顯示「等待 …」**：路徑不對，或 Supervisor 還沒寫出第一版計畫。
- **沒有「嘗試」這一項**：找不到 `.pi-supervisor/state.json`。plan-view 是從 `plan.md` 所在的目錄找這個檔案，所以要傳 repo 根目錄下的 `plan.md`，不要傳它的複本。
- **`e` 顯示「plan.md 讀不懂，未套用」**：草稿格式有誤，例如任務 ID 重複，或依賴了不存在的任務。照訊息修正後再存檔。也可以自己執行 `pi-supervisor plan-check .pi-supervisor/plan.draft.md` 檢查。
- **`e` 顯示「通知 Supervisor 失敗」**：`--supervisor` 的名稱不對，或那個終端機已經不在了。修改已經套用，Supervisor 下次呼叫工具時會讀到。
- **`b` 回答「（失敗）nothing has been started in this folder yet」**：這個目錄還沒跑過 pi-supervisor。
- **點擊沒反應**：終端機不支援滑鼠回報，或者 tmux 沒開 `set -g mouse on`。改用鍵盤操作。

## 開發

```bash
cargo run -- /path/to/plan.md                 # 直接跑
cargo build --release && ./target/release/plan-view /path/to/plan.md
```

所有程式碼都在 `src/main.rs`：

| 部分 | 函式 |
|---|---|
| 解析 plan.md | `parse_plan` |
| 讀 state.json | `parse_state`（測試用 `fixture` 的 JSON） |
| 讀取最後事件和主幹分數紀錄 | `read_journal` |
| stage 分組（照依賴深度） | `stages_of` |
| 任務狀態（完成／執行中／重試／失敗／待辦／等依賴） | `App::phase`、`Phase` |
| 時間與預算 | `elapsed_minutes`、`time_text` |
| 顏色 | `Theme`（`COLORTERM`/`TERM` 沒有 truecolor 就退回基本色） |
| 畫面 | `App::draw_at`、`App::header_lines`、`App::task_lines`、`App::detail_rows` |
| 編輯流程 | `App::edit_plan` |
| 問答 | `App::ask` |
| 事件迴圈 | `run` |

`cargo test` 跑的是 renderer 的迴歸測試：stage 分組與完成數、時間的四種壞時間戳與超時不壓縮、CJK 寬度與換行、狀態判斷（重試不等於失敗）、60/80/100/120 欄都不溢出、以及選取背景橫跨整行但不蓋掉執行狀態的顏色。

plan.md 的格式以 pi-supervisor 的 `src/plan.mjs`（`renderPlan`、`parsePlan`）為準。那邊新增或改名欄位時，要同步改這裡的 `field_key` 和 `status_key`。

這個專案原本放在 `goal-driven-agent/bench/plan-view/`，搬出來時用 `git subtree split` 保留了原本的 commit 歷史。
