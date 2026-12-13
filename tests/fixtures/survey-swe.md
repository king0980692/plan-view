# 競品調研

## Evidence

### F-01 — 工作區切換可保留搜尋

- Source: Demo Board 官方介面
- URL: [搜尋頁](https://example.org/board/search)
- Accessed: 2026-12-12
- Location: 搜尋結果頁 → 切換工作區 → 返回
- Evidence type: 瀏覽操作

切回工作區時保留查詢文字。

### F-02 — 測試固定同一個 commit

- Source: example/demo-board
- URL: https://github.com/example/demo-board/blob/3a9fe2a6dd9c7b4fac89b5b839c047c7e5c49c20/tests/search.ts#L24-L37
- Accessed: 2026-12-12
- Location: tests/search.ts L24–L37
- Evidence type: 固定 commit 程式碼

## Verification

F-01 是實際瀏覽，F-02 是固定版本的程式碼閱讀。

## Comparison

| Finding ID | Scope | Recommendation |
| --- | --- | --- |
| F-01 | 搜尋狀態 | 本輪採納 |
| F-02 | 回歸測試 | 驗證 F-01 |
