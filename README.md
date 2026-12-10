# plan-view

即時檢視 pi-supervisor（`~/goal-driven-agent`） 一次執行的 `plan.md`。這是一個終端機介面（TUI），用 Rust、ratatui 和 crossterm 寫成。

- 每個任務一行，顯示狀態、難度和標題。每 2 秒重讀一次檔案。
- 點一下任務，或選取後按 Enter，會展開一棵樹，列出它的依賴、每次嘗試用了哪台機器、哪個 agent 和模型、花了多久、為什麼失敗，以及驗收指令、備註和描述。
- 按 `e` 可以改 `plan.md`，改完會通知 Supervisor 接手新計畫。
- 按 `b` 可以問 Supervisor 旁支問題，不會打斷它正在做的事。

```
17:19:42  /Users/leon/runs/shop-01/plan.md
[x] stage-1: T1 建立專案骨架
[ ] stage-2: T2、T3（1/2 完成）
> baseline 0.812 · 最佳 0.834 · Worker 時間 74/480 分

▸ ✓ medium   完成    T1 — 建立專案骨架
▾ ▶ tough    執行中  T2 [實驗] — 換成梯度提升模型
  ├─ 依賴: T1
  ├─ 嘗試 a1: ✗ leon · claude claude-opus-5-5 high · medium · 31/60 分
  │           verify failed: 2 tests failing
  ├─ 嘗試 a2: ▶ gx10 · claude claude-opus-5-5 max · tough · 12/120 分
  ├─ 驗收: npm test
  └─ 描述: ...
▸ · light    待辦    T3 — 補 README
點任務展開/收合 · ↑↓ 選擇 · Enter 切換 · a/c 全展開/收合 · e 編輯 plan.md · b 問 Supervisor · q 離開
```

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
| 滑鼠左鍵點任務 | 展開或收合那個任務 |
| 滑鼠滾輪 | 捲動任務清單 |
| `↑` `↓`、`k` `j` | 選擇任務 |
| `Enter`、空白鍵 | 展開或收合選取的任務 |
| `a` / `c` | 全部展開 / 全部收合 |
| `e` | 用編輯器修改 `plan.md`，游標會停在選取的任務 |
| `b` | 問 Supervisor 一個問題 |
| `PgUp` / `PgDn` | 捲動問答面板 |
| `x` | 清除問答面板（所有問題都回答完才能清） |
| `Esc` | 收起問答面板；面板沒開時離開 |
| `q`、`Ctrl-C` | 離開 |

## 讀哪些檔案

plan-view 只讀兩個檔案，都是 pi-supervisor 的引擎寫的：

- **`plan.md`**：計畫本身，用來畫任務清單和上方的 stage 進度。
- **`.pi-supervisor/state.json`**：跟 `plan.md` 放在同一個目錄下。plan-view 只取其中的 `attempts`，也就是每次嘗試的機器、agent、模型、思考強度、時限、開始和結束時間、結果和原因。這個檔案不存在時，任務的樹狀內容裡就不會有「嘗試」這一項。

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

- `[x] stage…`、`[ ] stage…` 和 `> …` 這些行會顯示在畫面上方。
- `## 任務`（或 `## Tasks`）底下的每個 `### <ID> — <標題>` 就是一個任務。
- 其他段落，例如目標、規格、指標，plan-view 不會顯示。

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
| 讀 state.json 的嘗試紀錄 | `read_attempts` |
| 畫面 | `App::draw`、`App::task_lines` |
| 編輯流程 | `App::edit_plan` |
| 問答 | `App::ask` |
| 事件迴圈 | `run` |

plan.md 的格式以 pi-supervisor 的 `src/plan.mjs`（`renderPlan`、`parsePlan`）為準。那邊新增或改名欄位時，要同步改這裡的 `field_key` 和 `status_key`。

這個專案原本放在 `goal-driven-agent/bench/plan-view/`，搬出來時用 `git subtree split` 保留了原本的 commit 歷史。
