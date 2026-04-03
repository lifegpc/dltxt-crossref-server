use std::cmp::{min, Ordering, Reverse};
use std::collections::{BTreeMap, BinaryHeap, HashMap};
use std::path::Path;

use serde::{Deserialize, Serialize};

pub const SERVER_VERSION: &str = "1.0.0";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineInfo {
    pub file_name: String,
    pub line_number: usize,
    pub jp_line: String,
    pub tr_line: String,
}

#[derive(Debug, Clone)]
struct LineIndex {
    jp_nospace: Vec<char>,
    jp_len: usize,
    file_basename: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineSearchResult {
    pub line_info: LineInfo,
    pub score: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateFileRequest {
    pub file_name: String,
    pub mtime_ms: f64,
    pub jp_lines: Vec<String>,
    pub jp_line_numbers: Vec<usize>,
    pub tr_lines: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateRequest {
    pub files: Vec<UpdateFileRequest>,
    pub removed_files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateResponse {
    pub updated_files: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchRequest {
    pub query: String,
    pub threshold: i32,
    pub limit: usize,
    pub cur_file_path: String,
    pub cur_line_number: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResponse {
    pub results: Vec<LineSearchResult>,
    pub exact_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthResponse {
    pub ok: bool,
    pub version: String,
}

#[derive(Default)]
pub struct IndexState {
    pub next_id: u64,
    pub lines: HashMap<u64, LineInfo>,
    line_index: HashMap<u64, LineIndex>,
    pub file_to_ids: HashMap<String, Vec<u64>>,
    pub file_mtime: HashMap<String, f64>,
    pub len_to_ids: BTreeMap<usize, Vec<u64>>,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
struct ScoredId {
    id: u64,
    score: i32,
}

impl Ord for ScoredId {
    fn cmp(&self, other: &Self) -> Ordering {
        self.score
            .cmp(&other.score)
            .then_with(|| self.id.cmp(&other.id))
    }
}

impl PartialOrd for ScoredId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

pub fn health_response() -> HealthResponse {
    HealthResponse {
        ok: true,
        version: SERVER_VERSION.to_string(),
    }
}

pub fn apply_update(state: &mut IndexState, req: UpdateRequest) -> UpdateResponse {
    for file in req.removed_files {
        remove_file(state, &file);
    }

    let mut updated_files = 0usize;
    for file in req.files {
        if let Some(prev_mtime) = state.file_mtime.get(&file.file_name) {
            if (*prev_mtime - file.mtime_ms).abs() < f64::EPSILON {
                continue;
            }
        }

        remove_file(state, &file.file_name);
        let file_basename = basename(&file.file_name);
        let line_count = min(
            file.jp_lines.len(),
            min(file.jp_line_numbers.len(), file.tr_lines.len()),
        );
        let mut ids: Vec<u64> = Vec::with_capacity(line_count);
        for i in 0..line_count {
            let id = state.next_id;
            state.next_id += 1;
            let jp_line = file.jp_lines[i].clone();
            let jp_nospace = remove_space(&jp_line);
            let line_info = LineInfo {
                file_name: file.file_name.clone(),
                line_number: file.jp_line_numbers[i],
                jp_line,
                tr_line: file.tr_lines[i].clone(),
            };
            let chars: Vec<char> = jp_nospace.chars().collect();
            let jp_len = chars.len();
            let line_index = LineIndex {
                jp_len,
                jp_nospace: chars,
                file_basename: file_basename.clone(),
            };
            state.lines.insert(id, line_info);
            state.line_index.insert(id, line_index);
            state.len_to_ids.entry(jp_len).or_default().push(id);
            ids.push(id);
        }
        state.file_to_ids.insert(file.file_name.clone(), ids);
        state.file_mtime.insert(file.file_name, file.mtime_ms);
        updated_files += 1;
    }

    UpdateResponse { updated_files }
}

pub fn perform_search(state: &IndexState, req: &SearchRequest) -> SearchResponse {
    let query_nospace: Vec<char> = remove_space(&req.query).chars().collect();
    let query_len = query_nospace.len();
    let cur_basename = basename(&req.cur_file_path);

    if req.limit == 0 {
        return SearchResponse {
            results: Vec::new(),
            exact_count: 0,
        };
    }

    let t = req.threshold.clamp(1, 100) as usize;
    let min_len = (query_len * t).checked_div(200_usize.saturating_sub(t)).unwrap_or(0);
    let max_len = (query_len * 200).checked_div(t).unwrap_or(usize::MAX);

    let mut actual_min = min_len;
    while actual_min <= query_len {
        if query_len.abs_diff(actual_min) <= max_distance_for_threshold(query_len + actual_min, req.threshold) {
            break;
        }
        actual_min += 1;
    }

    let mut actual_max = max_len;
    while actual_max >= query_len {
        if query_len.abs_diff(actual_max) <= max_distance_for_threshold(query_len + actual_max, req.threshold) {
            break;
        }
        actual_max -= 1;
    }

    // Keep only top-N matches to avoid sorting all candidates in large indexes.
    let mut best = BinaryHeap::<Reverse<ScoredId>>::with_capacity(req.limit);
    for (_, ids) in state.len_to_ids.range(actual_min..=actual_max) {
        for &id in ids {
            let line_index = match state.line_index.get(&id) {
                Some(v) => v,
                None => continue,
            };

            let line_info = match state.lines.get(&id) {
                Some(v) => v,
                None => continue,
            };

            let can_use = line_index.file_basename != cur_basename
                || (line_info.file_name == req.cur_file_path
                    && line_info.line_number != req.cur_line_number);
            if !can_use {
                continue;
            }

            let score = match compute_score_with_threshold(
                &query_nospace,
                query_len,
                &line_index.jp_nospace,
                line_index.jp_len,
                req.threshold,
            ) {
            Some(v) => v,
            None => continue,
        };

        let candidate = ScoredId { id, score };
        if best.len() < req.limit {
            best.push(Reverse(candidate));
            continue;
        }

        let should_replace = best
            .peek()
            .map(|worst| candidate > worst.0)
            .unwrap_or(false);
        if should_replace {
            best.pop();
            best.push(Reverse(candidate));
        }
        }
    }

    let mut top_ids: Vec<ScoredId> = best.into_iter().map(|v| v.0).collect();
    top_ids.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.id.cmp(&b.id)));

    let mut results: Vec<LineSearchResult> = Vec::with_capacity(top_ids.len());
    for scored in top_ids {
        if let Some(line) = state.lines.get(&scored.id) {
            results.push(LineSearchResult {
                line_info: line.clone(),
                score: scored.score,
            });
        }
    }
    let exact_count = results.iter().filter(|r| r.score == 100).count();

    SearchResponse {
        results,
        exact_count,
    }
}

fn remove_file(state: &mut IndexState, file_name: &str) {
    if let Some(ids) = state.file_to_ids.remove(file_name) {
        for id in ids {
            state.lines.remove(&id);
            if let Some(line_index) = state.line_index.remove(&id) {
                if let Some(len_ids) = state.len_to_ids.get_mut(&line_index.jp_len) {
                    if let Some(pos) = len_ids.iter().position(|&x| x == id) {
                        len_ids.swap_remove(pos);
                    }
                }
            }
        }
    }
    state.file_mtime.remove(file_name);
}

fn remove_space(text: &str) -> String {
    text.split_whitespace().collect::<String>()
}

fn compute_score_with_threshold(
    query_nospace: &[char],
    query_len: usize,
    text_nospace: &[char],
    text_len: usize,
    threshold: i32,
) -> Option<i32> {
    let total_len = query_len + text_len;
    if total_len == 0 {
        return if threshold <= 100 { Some(100) } else { None };
    }

    let threshold = threshold.clamp(0, 100);
    let max_dist = max_distance_for_threshold(total_len, threshold);
    if query_len.abs_diff(text_len) > max_dist {
        return None;
    }

    let dist = bounded_levenshtein(query_nospace, text_nospace, max_dist);
    if dist > max_dist {
        return None;
    }

    let similarity = 1.0 - dist as f64 / (total_len as f64);
    let score = (100.0 * similarity).round() as i32;
    (score >= threshold).then_some(score.clamp(0, 100))
}

fn bounded_levenshtein(a: &[char], b: &[char], max_dist: usize) -> usize {
    let (a, b) = if a.len() < b.len() { (a, b) } else { (b, a) };
    let m = a.len();
    let n = b.len();
    
    if n - m > max_dist { return max_dist + 1; }
    if m == 0 { return if n <= max_dist { n } else { max_dist + 1 }; }
    
    let mut row: Vec<usize> = (0..=m).collect();
    
    for i in 1..=n {
        let b_c = b[i - 1];
        let mut diag = row[0];
        row[0] = i;
        let mut min_in_row = i;
        
        for j in 1..=m {
            let top = row[j];
            let top_left = diag;
            let left = row[j - 1];
            
            let a_c = a[j - 1];
            let cost = if a_c == b_c { 0 } else { 1 };
            
            let val = min(min(left + 1, top + 1), top_left + cost);
            
            diag = top;
            row[j] = val;
            min_in_row = min(min_in_row, val);
        }
        
        if min_in_row > max_dist {
            return max_dist + 1;
        }
    }
    
    row[m]
}

fn max_distance_for_threshold(total_len: usize, threshold: i32) -> usize {
    let remain = 100usize.saturating_sub(threshold as usize);
    (remain * total_len).div_ceil(100)
}

fn basename(file_path: &str) -> String {
    Path::new(file_path)
        .file_name()
        .and_then(|v| v.to_str())
        .unwrap_or(file_path)
        .to_string()
}

#[cfg(target_arch = "wasm32")]
mod wasm_exports {
    use super::{apply_update, health_response, perform_search, IndexState, SearchRequest, UpdateRequest};
    use serde::Deserialize;
    use serde_json::Value;
    use std::slice;
    use std::sync::{Mutex, OnceLock};

    #[derive(Deserialize)]
    struct WasmRequest {
        op: String,
        payload: Option<Value>,
    }

    static WASM_STATE: OnceLock<Mutex<IndexState>> = OnceLock::new();
    static mut LAST_OUT_LEN: usize = 0;
    static mut LAST_OUT_CAP: usize = 0;

    fn state() -> &'static Mutex<IndexState> {
        WASM_STATE.get_or_init(|| Mutex::new(IndexState::default()))
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn crossref_alloc(size: usize) -> *mut u8 {
        let mut buf = Vec::<u8>::with_capacity(size);
        let ptr = buf.as_mut_ptr();
        std::mem::forget(buf);
        ptr
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn crossref_dealloc(ptr: *mut u8, len: usize) {
        if ptr.is_null() || len == 0 {
            return;
        }
        unsafe {
            let _ = Vec::from_raw_parts(ptr, len, len);
        }
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn crossref_output_len() -> usize {
        unsafe { LAST_OUT_LEN }
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn crossref_output_cap() -> usize {
        unsafe { LAST_OUT_CAP }
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn crossref_call(ptr: *const u8, len: usize) -> *mut u8 {
        let result = std::panic::catch_unwind(|| {
            if ptr.is_null() {
                return write_output_error("null input pointer");
            }

            let req_text = unsafe {
                let bytes = slice::from_raw_parts(ptr, len);
                match std::str::from_utf8(bytes) {
                    Ok(v) => v,
                    Err(e) => return write_output_error(&format!("utf8 decode failed: {e}")),
                }
            };

            let req: WasmRequest = match serde_json::from_str(req_text) {
                Ok(v) => v,
                Err(e) => return write_output_error(&format!("json parse failed: {e}")),
            };

            let response = match req.op.as_str() {
                "health" => serde_json::json!({ "ok": true, "data": health_response() }),
                "update" => {
                    let payload = match req.payload {
                        Some(v) => v,
                        None => return write_output_error("missing payload for update"),
                    };
                    let update_req: UpdateRequest = match serde_json::from_value(payload) {
                        Ok(v) => v,
                        Err(e) => {
                            return write_output_error(&format!("update payload decode failed: {e}"))
                        }
                    };
                    let mut guard = match state().lock() {
                        Ok(v) => v,
                        Err(_) => return write_output_error("state lock poisoned"),
                    };
                    let data = apply_update(&mut guard, update_req);
                    serde_json::json!({ "ok": true, "data": data })
                }
                "search" => {
                    let payload = match req.payload {
                        Some(v) => v,
                        None => return write_output_error("missing payload for search"),
                    };
                    let search_req: SearchRequest = match serde_json::from_value(payload) {
                        Ok(v) => v,
                        Err(e) => {
                            return write_output_error(&format!("search payload decode failed: {e}"))
                        }
                    };
                    let guard = match state().lock() {
                        Ok(v) => v,
                        Err(_) => return write_output_error("state lock poisoned"),
                    };
                    let data = perform_search(&guard, &search_req);
                    serde_json::json!({ "ok": true, "data": data })
                }
                _ => return write_output_error("unsupported operation"),
            };

            match serde_json::to_vec(&response) {
                Ok(out) => write_output(out),
                Err(e) => write_output_error(&format!("response encode failed: {e}")),
            }
        });

        match result {
            Ok(ptr) => ptr,
            Err(_) => write_output_error("panic in crossref wasm runtime"),
        }
    }

    fn write_output_error(msg: &str) -> *mut u8 {
        let payload = serde_json::json!({ "ok": false, "error": msg });
        match serde_json::to_vec(&payload) {
            Ok(out) => write_output(out),
            Err(_) => std::ptr::null_mut(),
        }
    }

    fn write_output(mut out: Vec<u8>) -> *mut u8 {
        let out_ptr = out.as_mut_ptr();
        let out_len = out.len();
        let out_cap = out.capacity();
        std::mem::forget(out);
        unsafe {
            LAST_OUT_LEN = out_len;
            LAST_OUT_CAP = out_cap;
        }
        out_ptr
    }
}
