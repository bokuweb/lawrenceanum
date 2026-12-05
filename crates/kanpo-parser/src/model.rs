//! 改め文の構造化表現。`reconstruct_vertical` が出すマーカー付きテキストを、
//! HTML や表など任意の形式に変換しやすい構造化データへ整える。
//!
//! - `Document` — 1 件の改め文。形式（prose/shinkyu）とブロック列。
//! - `Block` — 段落（散文）か、新旧対照表（改正後/改正前）。
//! - `Run` — 連続するテキスト片。傍線（下線）の有無を持つ。
//!
//! 通常のテキスト解析では傍線は `false`。PDF の元の字形を使う
//! `source_underlines` の明示実行で、対応が確認できた欄の Run に傍線を付けられる。

use serde::Serialize;

use crate::format::detect_format;
use crate::trace::{parse_table_marker, Table, SHINKYU_END};

/// 改め文 1 件の構造化表現。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Document {
    /// "prose" | "shinkyu" | "unknown"。
    pub format: String,
    /// 文書を構成するブロック列（出現順）。
    pub blocks: Vec<Block>,
}

/// 文書ブロック。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Block {
    /// 散文（前文・散文改め文など）。
    Paragraph { runs: Vec<Run> },
    /// 新旧対照表の 1 段。条（別表）ごとの行に分け、各行で改正後/改正前を対応させる。
    Shinkyu {
        rows: Vec<ShinkyuRow>,
        /// Actual source field names. Omission retains the legacy amendment pair.
        #[serde(skip_serializing_if = "Option::is_none")]
        labels: Option<crate::ComparisonLabels>,
    },
}

/// 新旧対照表の 1 行（条・別表など 1 単位）。改正後/改正前のセル。
/// 片側のみ存在する行（新設・削除）はもう一方が空 Vec になる。
/// 別表（罫線で区切られた表）の行では `after_table`/`before_table` に 2D 表が入る。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ShinkyuRow {
    pub after: Vec<Run>,
    pub before: Vec<Run>,
    /// 別表の改正後側 2D 表（あれば）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_table: Option<NestedTable>,
    /// 別表の改正前側 2D 表（あれば）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_table: Option<NestedTable>,
}

/// 罫線の表を復元した 2D 表。`rows[r][c]` がセルの Run 列。
///
/// 結合セルは `merges` に左上のマスと広がりを持ち、結合で覆われる残りのマスは空になる。
/// 縦組みの表は「縦の列＝行」に転置している（右の列が 1 行目）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NestedTable {
    pub rows: Vec<Vec<Vec<Run>>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub merges: Vec<CellMerge>,
    /// Rows that continue the row before them over a page break: the source
    /// draws no rule across any column at the break (D15). Their cells keep
    /// their text here, in source order; the writer moves it into the row
    /// before as its last step. In-memory layout provenance, like
    /// `MediaAnalysis::table_continuations`: not part of the text model.
    #[serde(skip)]
    pub seams: Vec<usize>,
}

/// 結合セル（`row`・`col` の位置から `rowspan` × `colspan` マス）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CellMerge {
    pub row: usize,
    pub col: usize,
    pub rowspan: usize,
    pub colspan: usize,
}

/// 同一スタイルが続くテキスト片。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Run {
    pub text: String,
    /// 傍線（下線）が付いているか。通常の文字解析では false。
    #[serde(default, skip_serializing_if = "is_false")]
    pub underline: bool,
    /// 本文の流れの中に置かれた表（あれば `text` は空）。新旧対照表のセルの中の別表など。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table: Option<NestedTable>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl Run {
    /// 傍線無しのプレーンな Run を作る。
    pub fn plain(text: impl Into<String>) -> Self {
        Run {
            text: text.into(),
            underline: false,
            table: None,
        }
    }
}

/// テキストの 1 セル（複数行）を 1 つの Run に畳む。空なら空 Vec。
/// 縦書きの列折り返しで途中改行された行は結合し、条・号・文末などの構造的改行のみ残す。
fn cell_runs(lines: &[&str]) -> Vec<Run> {
    let text = join_wrapped_lines(lines);
    if text.is_empty() {
        Vec::new()
    } else {
        vec![Run::plain(text)]
    }
}

/// 縦書きの列折り返し（語の途中での改行）を結合する。
///
/// 各行は復元時の 1 縦列に相当し、列幅で途中改行される。文末（`。`）で終わる行や、
/// 次行が構造マーカー（`第○条` / 号（一・二…/イ・ロ…/数字）/ `（見出し）` / `別表` /
/// `附則`）で始まる箇所だけ改行を残し、それ以外は連結して読みやすくする。
fn join_wrapped_lines(lines: &[&str]) -> String {
    let trimmed: Vec<&str> = lines.iter().map(|l| l.trim()).collect();
    // Evidence uses original boundary spaces, before legacy rendering trims them.
    let reference_breaks = crate::quoted_references::boundaries(lines);
    let indices: Vec<usize> = trimmed.iter().enumerate().filter_map(|(i,l)|(!l.is_empty()).then_some(i)).collect();
    let lines: Vec<&str> = indices.iter().map(|&i|trimmed[i]).collect();
    let mut out = String::new();
    for (idx, line) in lines.iter().enumerate() {
        let starts_line = out.is_empty() || out.ends_with('\n');
        out.push_str(line);
        if idx + 1 < lines.len() {
            let ends_sentence = line.ends_with('。') || line.ends_with('！') || line.ends_with('？');
            // 表の目印の行は前後とも改行で区切る（表を本文に連結しない）。
            let around_table = parse_table_marker(line).is_some() || parse_table_marker(lines[idx + 1]).is_some();
            // 省略の印（「〔２・３　略〕」）は 1 列を占めるので、後ろの列もつなげない。前の行につないだ印
            // （「修業〔項を加える。〕年限…」。隣の欄の印が文の途中に紛れ込んだもの）は文の続きを切らない。
            let after_note = starts_line && line.starts_with(['〔', '［']) && is_bracket_note(line);
            // 「…法律第」＋「二十六号）…」のように語の途中で切れた行は、次が号の頭に見えても続ける。
            let mid_word = line.ends_with('第');
            // 漢数字の続き（「十六号）…」）は、前の列が下まで埋まっているときだけ折り返しとみなす。
            // 短い列のあとの数は、1 列に 1 つずつ並べた地番（「四四三番二」「四四五番二」）などの区切り。
            let wrapped_number = fills_column(&lines, idx)
                && (continues_number(line, lines[idx + 1]) || starts_reference(lines[idx + 1]) || continues_parenthetical(line, lines[idx + 1]) || continues_enclosed_reference(line, lines[idx + 1]));
            let reference = indices[idx].checked_add(1) == Some(indices[idx+1]) && reference_breaks.contains(&indices[idx]);
            // A column set to its end inside a parenthesis that is still open: the label at the head of the next
            // column is a reference inside that parenthesis (「…往復（④ハ」＋「（ロ）に定める…場合を含む）し、」).
            let paragraph = out.rsplit('\n').next().unwrap_or("");
            let inside_parenthesis = fills_column(&lines, idx)
                && !line.ends_with(['）', '、'])
                && lines[idx + 1].starts_with('（')
                && paragraph.matches('（').count() > paragraph.matches('）').count();
            if ends_sentence || around_table || after_note || (starts_structural_marker(lines[idx + 1]) && !mid_word && !wrapped_number && !reference && !inside_parenthesis) {
                out.push('\n');
            } else if latin_prose_wrap(line, lines[idx + 1]) {
                out.push(' ');
            }
        }
    }
    out.trim().to_string()
}

/// 欧文の文の行末で語間が改行になったか（「…GREAT BRITAIN」＋「AND NORTHERN IRELAND」）。
///
/// 欧文は語の途中で区切るときにハイフンを付け、語間で改行する。改行の前後の英字が、どちらも
/// 行の中に欧文の語間（元の字の空きから復元した半角空白）を持つ欧文の続きにあるときだけ、
/// 消えた語間を戻す。語間の無い URL や記号の列（「…/sustainabi」＋「lity/…」）、
/// 和文の中の 1 語（「英字表記：Hedayatullah」）は推測しない。頁・行の番号だけの欄に全角空白で続く
/// 表の欄の欧文（正誤表の「八三　八〜九　CAUTION-MAY CONTAIN FLA」＋「MMABLE VAPOUR」）は、
/// 狭い欄で語の途中を区切ることがあるので戻さない。括弧付きの項目番号に続く本文（「（５）　The place」）は表ではない。
fn latin_prose_wrap(line: &str, next: &str) -> bool {
    let latin = |c: char| c.is_ascii_alphanumeric() || " .,;:'’()&/-‑".contains(c);
    let spaced = |run: &str| {
        let cs: Vec<char> = run.chars().collect();
        cs.windows(3).any(|w| (w[0].is_ascii_alphabetic() || ".,;:".contains(w[0])) && w[1] == ' ' && w[2].is_ascii_alphabetic())
    };
    let tail: String = {
        let mut cs: Vec<char> = line.chars().rev().take_while(|&c| latin(c)).collect();
        cs.reverse();
        cs.into_iter().collect()
    };
    let head: String = next.chars().take_while(|&c| latin(c)).collect();
    let before = &line[..line.len() - tail.len()];
    let locator = before.strip_suffix('\u{3000}').is_some_and(|b| {
        let field = b.rsplit('\u{3000}').next().unwrap_or("");
        !field.is_empty() && field.chars().all(|c| "〇一二三四五六七八九十百千0123456789０１２３４５６７８９〜～・、".contains(c))
    });
    !locator
        && line.ends_with(|c: char| c.is_ascii_alphabetic())
        && next.starts_with(|c: char| c.is_ascii_alphabetic())
        && spaced(&tail)
        && spaced(&head)
}

/// 行頭が条文の構造マーカー（条・号・見出し・別表・附則・省略の印）か。列折り返し結合で改行を残す判定に使う。
fn starts_structural_marker(line: &str) -> bool {
    let mut chars = line.chars();
    match chars.next() {
        Some('第') | Some('（') | Some('(') | Some('別') | Some('附') => true,
        // 号: 漢数字・カタカナ列記・全角/半角数字で始まる（語の途中で折り返した数は呼び出し側で除く）。
        Some(c) if "一二三四五六七八九十".contains(c) => true,
        Some(c) if "イロハニホヘトチリヌルヲワカヨタレソツネ".contains(c) => true,
        Some(c) if c.is_ascii_digit() || ('０'..='９').contains(&c) => true,
        // 括弧付きの番号を 1 字で組んだ号の細分（「⑴」「⒤」）。原本の字形は「（ｉ）」と同じ位置に立つ。
        Some(c) if ('⑴'..='⒇').contains(&c) || ('⒜'..='⒵').contains(&c) => true,
        // 省略・新設などの印（「〔四・五　略〕」「〔新設〕」「［表略］」）は、本文の後ろに続けず行を分ける。
        Some('〔') | Some('［') => is_bracket_note(line),
        _ => false,
    }
}

/// `lines[idx]` が下まで埋まった列か（近くの行の長さとくらべる。半角の字は 0.5 字で数える）。
///
/// 復元したテキストの 1 行は縦書きの 1 列なので、語の途中で折り返す行は列の下端まで字が詰まっている。
fn fills_column(lines: &[&str], idx: usize) -> bool {
    let width = |l: &str| l.chars().map(|c| if (c as u32) < 0x100 || ('｡'..='ﾟ').contains(&c) { 0.5 } else { 1.0 }).sum::<f32>();
    let lo = idx.saturating_sub(4);
    let hi = (idx + 2).min(lines.len());
    let longest = lines[lo..hi].iter().map(|l| width(l)).fold(0.0, f32::max);
    width(lines[idx]) >= (longest * 0.8).max(18.0)
}

/// 行頭の `〔…〕`・`［…］` が、新旧対照表の省略・新設・削除などの印か（「〔２・３　略〕」「〔同上〕」
/// 「〔新設〕」「〔第二項を加える。〕」）。「〔　〕の記載」のような本文中の括弧は印でない。
///
/// 印は 1 列を占めるので、後ろに同じ行で本文が続くもの（「〔項を加える。〕年限二年以上の…」。
/// 隣の欄の印が文の途中に紛れ込んだもの）は印として扱わない。印が続く（「〔略〕〔２・３　略〕」）のはよい。
fn is_bracket_note(line: &str) -> bool {
    let mut rest = line.trim();
    let mut found = false;
    while let Some(close) = rest.strip_prefix('〔').map(|_| '〕').or_else(|| rest.strip_prefix('［').map(|_| '］')) {
        let body = &rest[rest.chars().next().map_or(0, char::len_utf8)..];
        let Some(end) = body.find(close) else {
            return false;
        };
        let inner = body[..end].trim();
        if !["略", "同上", "同左", "新設", "削る", "削除", "加える。", "削る。", "挿入"].iter().any(|s| inner.ends_with(s)) {
            return false;
        }
        found = true;
        rest = body[end + close.len_utf8()..].trim_start_matches([' ', '　']);
    }
    found && rest.is_empty()
}

/// 行頭の漢数字が号の番号でなく、`prev` の行の末尾から折り返した数の続きか。
///
/// 号の番号ではありえない並び（[`NumberCue::Strong`]）なら続き。それ以外は `prev` が数の途中
/// （「第四十」「四万」「「三〇一、」「（平成」）で終わるときだけ続きとする（「…第四十一条の十」＋
/// 「六の二第一項…」）。位取りの数は地番や表の値を 1 列に 1 つずつ並べたもの（「四四三番二」
/// 「四四五番二」）でもあるので、形だけでは続きとしない。
fn continues_number(prev: &str, line: &str) -> bool {
    let mid_number = prev.ends_with(|c: char| "一二三四五六七八九十百千〇万億、・「（第".contains(c))
        || ["明治", "大正", "昭和", "平成", "令和"].iter().any(|era| prev.ends_with(era));
    match kanji_number_cue(line) {
        NumberCue::Heading => false,
        NumberCue::Strong => true,
        NumberCue::Plain | NumberCue::Positional => mid_number,
    }
}

/// 行頭が号・項を指す語（「第七号並びに…」「第二項の規定により…」）か。条の見出し（「第十条　」）と違い、
/// 号・項は「第…号」「第…項」の形で行頭に立たないので、前の行から折り返した語の続き。
fn starts_reference(line: &str) -> bool {
    const NUMERAL: &str = "一二三四五六七八九十百千〇";
    let Some(rest) = line.strip_prefix('第') else {
        return false;
    };
    let mut chars = rest.chars().peekable();
    let mut digits = 0;
    while let Some(&c) = chars.peek() {
        if NUMERAL.contains(c) {
            digits += 1;
            chars.next();
        } else if c == 'の' && digits > 0 {
            chars.next();
        } else {
            break;
        }
    }
    let kind = chars.next();
    digits > 0 && matches!(kind, Some('号' | '項')) && !chars.next().is_some_and(char::is_whitespace)
}

/// 行頭の括弧付き番号の 1 字（「⒳」）が細分の頭でなく、`prev` の行末の参照（「同号（４０）」「第二号」）から
/// 折り返した参照の続き（「同号（４０）」＋「⒳中「及び換気用」を…」）か。
fn continues_enclosed_reference(prev: &str, line: &str) -> bool {
    line.starts_with(|c: char| ('⑴'..='⒇').contains(&c) || ('⒜'..='⒵').contains(&c)) && prev.ends_with(['）', ')', '号', '項', '条'])
        && !prev.ends_with("。）")
}

/// 行頭の `（` が見出し（「（経過措置）」）や番号（「（１）」「（イ）」）でなく、`prev` の行から折り返した
/// 括弧書き（「…に関する法律」＋「（昭和五十七年法律第八十号）第七十条…」）か。1 行で閉じない括弧で、
/// `prev` が文や括弧書きの終わり（「。」「）」）で終わっていないもの。
fn continues_parenthetical(prev: &str, line: &str) -> bool {
    let Some(inner) = line.strip_prefix('（') else {
        return false;
    };
    // 番号の括弧（「（１４）　」「（イ）」「（乙）」）。
    let label: String = inner.chars().take_while(|&c| c != '）').collect();
    let numbered = inner.contains('）')
        && label.chars().count() <= 4
        && label.chars().all(|c| c.is_ascii_alphanumeric() || c.is_numeric() || "一二三四五六七八九十ⅰⅱⅲⅳⅴⅵⅶⅷⅸⅹイロハニホヘトチリヌルヲ甲乙丙丁".contains(c) || ('ａ'..='ｚ').contains(&c) || ('Ａ'..='Ｚ').contains(&c));
    // 1 行で閉じる見出し（「（経過措置）」）。
    let caption = line.ends_with('）') && line.matches('（').count() == line.matches('）').count();
    !numbered && !caption && !prev.ends_with(['。', '）'])
}

/// 行頭の漢数字が前の行からの続きである手がかり。
#[derive(Debug, PartialEq, Eq)]
enum NumberCue {
    /// 漢数字で始まらない行。または数の後ろが空白（「四　」「四一八〇　防府北飛行場」）で、号の番号や表の行の頭。
    Heading,
    /// 号の番号かもしれない（手がかり無し。散文の段落では号の番号の後ろの空白が落ちる）。
    Plain,
    /// 位取りで書いた数（「四、五〇〇」「三・〇五MHz」「一三、五〇〇」）。号の番号は「十四」のように書く。
    Positional,
    /// 号の番号ではありえない並び（「十六号）」「十三年法律第…」）。
    Strong,
}

/// 行頭の漢数字が号の番号か、前の行で折り返した語の続きかの手がかり。
///
/// 号の番号（「四　」「三の二　」「四〜九　」）は空白で本文と区切られる。散文の段落では空白が落ちて
/// 「二前号に規定する…」「三日本郵政株式会社」のようにもなるので、空白が無いだけでは続きとみなさず、
/// 号の番号ではありえない並びのときだけ続きとする:
///
/// - 位取りで書いた数（[`NumberCue::Positional`]）
/// - 数の直後が号・条・項・円・閉じ括弧（「十六号）」「五条の二十三」「一項」「七九〇円」）
/// - 法令番号・日付・期間の途中（「十三年法律第…」「八日）から」「六月以内」「十日まで」）
fn kanji_number_cue(line: &str) -> NumberCue {
    const DIGITS: &str = "一二三四五六七八九";
    const NUMERAL: &str = "一二三四五六七八九十百千万億〇";
    let chars: Vec<char> = line.chars().collect();
    // 数（「三の二」「四・五」「四、五〇〇」の区切りも含める）の終わりまで進む。
    let mut i = 0;
    while i < chars.len() {
        let separator = matches!(chars[i], 'の' | '・' | '、' | '〜') && chars.get(i + 1).is_some_and(|c| NUMERAL.contains(*c));
        if !NUMERAL.contains(chars[i]) && !separator {
            break;
        }
        i += 1;
    }
    let number = &chars[..i];
    let rest: String = chars[i..].iter().take(16).collect();
    // 空白で区切った数は号の番号や表の行の頭（「四　」「四一八〇　防府北飛行場」）。
    if i == 0 || rest.starts_with(char::is_whitespace) {
        return NumberCue::Heading;
    }
    let positional = number.contains(&'〇') || number.windows(2).any(|w| DIGITS.contains(w[0]) && DIGITS.contains(w[1]));
    if positional {
        return NumberCue::Positional;
    }
    let Some(next) = rest.chars().next() else {
        return NumberCue::Plain;
    };
    let strong = |b: bool| if b { NumberCue::Strong } else { NumberCue::Plain };
    if matches!(next, '号' | '条' | '項' | '円' | '）' | '」' | '』' | 'の') {
        return strong(!["条例", "条約", "項目", "円滑"].iter().any(|w| rest.starts_with(w)));
    }
    // 「十三年法律第…」「二年厚生労働省令第…」: 年の後ろ、「第」の前が法令の種類で終わる。
    if let Some(law) = rest.strip_prefix('年').and_then(|r| r.split('第').next().filter(|_| r.contains('第'))) {
        if law.chars().count() <= 12 && law.ends_with(['律', '令', '則', '示']) {
            return NumberCue::Strong;
        }
    }
    strong(["日）", "日から", "日まで", "日以前", "日以後", "日分", "月）", "月以内", "月から", "月まで", "年以内", "年度）"]
        .iter()
        .any(|w| rest.starts_with(w)))
}

impl Document {
    /// `reconstruct_vertical` 由来のマーカー付きテキストを構造化する。
    ///
    /// 「改正後」「改正前」の独立見出し行を境に新旧対照表ブロックを作り、
    /// それ以外の連続行は段落ブロックにする。形式は [`detect_format`] で判定する。
    pub fn from_text(text: &str) -> Document {Self::from_text_mode(text,true)}
    fn from_text_mode(text:&str,comparison_markers:bool)->Document {
        let format = detect_format(text);
        let lines: Vec<&str> = text.lines().collect();
        let mut blocks: Vec<Block> = Vec::new();
        let mut para: Vec<&str> = Vec::new();
        let flush_para = |para: &mut Vec<&str>, blocks: &mut Vec<Block>| {
            let runs = cell_runs(para);
            if !runs.is_empty() {
                blocks.push(Block::Paragraph { runs });
            }
            para.clear();
        };
        let mut i = 0;
        let mut leading_before = false;
        while i < lines.len() {
            // Unit marker streams are After-first. A leading opposite role can
            // be ordinary Before/After prose or a detached fragment. Neither
            // authorizes borrowing the next record's Before. Preserve the
            // complete scope literally until an explicit table end resets it.
            if crate::ComparisonLabels::from_before(lines[i].trim()).is_some() {leading_before=true;}
            if let Some(labels) = crate::ComparisonLabels::from_after(lines[i].trim()).filter(|_|comparison_markers&&!leading_before).filter(|labels| {
                // Before must belong to this marker scope. EOF, the end marker,
                // or a fresh After may terminate a legitimate one-sided cell.
                lines[i+1..].iter().find_map(|line| {
                    let line=line.trim();
                    if let Some(other)=crate::ComparisonLabels::from_before(line){Some(other==*labels)}
                    else if line==SHINKYU_END || crate::ComparisonLabels::from_after(line).is_some(){Some(true)}
                    else{None}
                }).unwrap_or(true)
            }) {
                flush_para(&mut para, &mut blocks);
                // 改正後セル: 次の「改正前」まで。
                let after_start = i + 1;
                let mut j = after_start;
                while j < lines.len() && lines[j].trim()!=SHINKYU_END && crate::ComparisonLabels::from_after(lines[j].trim()).is_none() && crate::ComparisonLabels::from_before(lines[j].trim()).is_none() {
                    j += 1;
                }
                let after_lines = &lines[after_start..j];
                // 改正前セル: 次の「改正後」（次段の開始）か、表の終わりの目印まで。
                let paired=lines.get(j).is_some_and(|line|line.trim()==labels.before);
                let before_start = if paired {j+1}else{j};
                let mut k = before_start;
                while paired && k < lines.len() && crate::ComparisonLabels::from_after(lines[k].trim()).is_none() && crate::ComparisonLabels::from_before(lines[k].trim()).is_none() && lines[k].trim() != SHINKYU_END {
                    k += 1;
                }
                let before_lines = &lines[before_start..k];
                // 片側の帯にだけある附則（施行期日・経過措置）は改正全体の付則が帯に紛れ込んだもので、
                // 新旧対照表の条ではない。表の行から外し、表ブロックの後ろに段落として置く。
                // 両側にある附則（「附　則〔１〜24略〕」と「附　則〔１〜24同上〕」）は、改正される
                // 法令の附則の行なので表に残す。
                let mut rows = align_rows(after_lines, before_lines);
                // 附則の後に続く同じ側だけの行（「（施行期日）」で分かれた行）も附則の続き。
                let mut furisoku: Vec<Vec<Run>> = Vec::new();
                let mut furi_side: Option<bool> = None;
                rows.retain(|r| {
                    // 改め文の 1 文（「別表第一から別表第二十四までを次のように改める。」）も表の行ではない（号外第 213 号 15 ページ:
                    // 新旧対照表の後ろの改め文が表の行に紛れていた）。
                    let is_furi = |runs: &[Run]| {
                        let text: String = runs.iter().map(|x| x.text.as_str()).collect();
                        let t = text.trim();
                        runs.first().map(|x| starts_with_spaced(&x.text, "附則")).unwrap_or(false)
                            || (!t.contains('\n') && amend_sentence(t))
                    };
                    let one_sided = r.after.is_empty() || r.before.is_empty();
                    let side = r.before.is_empty();
                    let continues = one_sided && furi_side == Some(side);
                    if continues || (one_sided && (is_furi(&r.after) || is_furi(&r.before))) {
                        let content = if !r.after.is_empty() { r.after.clone() } else { r.before.clone() };
                        if !content.is_empty() {
                            furisoku.push(content);
                        }
                        furi_side = Some(side);
                        false
                    } else {
                        furi_side = None;
                        true
                    }
                });
                // 改正後・改正前とも空の行（空白だけの帯）は作らない。
                rows.retain(|r| !r.after.is_empty() || !r.before.is_empty());
                if !rows.is_empty() {
                    blocks.push(Block::Shinkyu {labels:(labels!=crate::ComparisonLabels::AMENDMENT).then_some(labels), rows });
                }
                for runs in furisoku {
                    blocks.push(Block::Paragraph { runs });
                }
                i = if lines.get(k).is_some_and(|l| l.trim() == SHINKYU_END) { k + 1 } else { k };
            } else if lines[i].trim() == SHINKYU_END {
                // 表の終わりの目印は本文に入れない（表の後ろに本文があればそれが段落になり、
                // 続く表とはつながらない。ページの切れ目のように間に本文が無ければつながる）。
                leading_before = false;
                i += 1;
            } else {
                para.push(lines[i]);
                i += 1;
            }
        }
        flush_para(&mut para, &mut blocks);
        Document {
            format,
            blocks: merge_continued_tables(blocks),
        }
    }

    /// [`Document::from_text`] と同じだが、テキスト中の表の目印（[`crate::trace::table_marker`]）を
    /// `tables` の表に置き換え、本文の流れの中の表（`Run::table`）にする。
    pub(crate) fn from_text_with_tables(text:&str,tables:&[Table])->Document{Self::from_text_tables_mode(text,tables,true,None)}
    pub(crate) fn from_paragraph_text_with_tables(text:&str,tables:&[Table])->Document{Self::from_text_tables_mode(text,tables,false,None)}
    fn from_text_tables_mode(text:&str,tables:&[Table],comparison_markers:bool,scopes:Option<&crate::native_table_scopes::Scopes>)->Document {
        let mut doc = Self::from_text_mode(text,comparison_markers);
        let splice = |runs: &mut Vec<Run>| *runs = join_adjacent_tables(splice_tables(std::mem::take(runs), tables),scopes);
        for block in &mut doc.blocks {
            match block {
                Block::Paragraph { runs } => splice(runs),
                Block::Shinkyu { rows ,..} => {
                    let mut spliced: Vec<(ShinkyuRow, Vec<TableRun>)> = vec![];
                    for mut r in std::mem::take(rows) {
                        let mut after = splice_tables(std::mem::take(&mut r.after), tables);
                        // A nested table whose cells continue over a page break
                        // keeps its comparison cell open as well: the row's
                        // field up to its next row heading is the rest of the
                        // previous row's field.
                        if let Some((_, runs)) = spliced.last_mut().filter(|_| r.after_table.is_none() && r.before_table.is_none()) {
                            if seam_continues(runs, &after, scopes) {
                                let (head, rest) = split_at_row_heading(after);
                                let blank = r.before.iter().all(|x| x.table.is_none() && x.text.trim().is_empty());
                                if rest.is_empty() && !blank {
                                    // The other side pairs with the whole field.
                                    after = head;
                                } else {
                                    runs.extend(head);
                                    if rest.is_empty() {
                                        continue;
                                    }
                                    after = rest;
                                }
                            }
                        }
                        spliced.push((r, after));
                    }
                    *rows = spliced
                        .into_iter()
                        .map(|(mut r, after)| {
                            r.after = join_adjacent_tables(after, scopes);
                            splice(&mut r.before);
                            r
                        })
                        .collect();
                }
            }
        }
        doc
    }

    pub(crate) fn from_source_text_with_tables(text:&str,scopes:&crate::native_table_scopes::Scopes)->Document{Self::from_text_tables_mode(text,scopes.tables(),true,Some(scopes))}
    pub(crate) fn from_source_paragraph_text_with_tables(text:&str,scopes:&crate::native_table_scopes::Scopes)->Document{Self::from_text_tables_mode(text,scopes.tables(),false,Some(scopes))}

    /// 構造化表現を `reconstruct_vertical` 互換のフラットテキストへ戻す。
    /// 記事分割・標題突合など既存のテキスト前提処理との後方互換に使う。
    pub fn to_text(&self) -> String {
        let mut out: Vec<String> = Vec::new();
        let runs_text = |runs: &[Run]| -> String { runs.iter().map(|r| r.text.as_str()).collect::<Vec<_>>().join("") };
        for block in &self.blocks {
            match block {
                Block::Paragraph { runs } => {
                    let t = runs_text(runs);
                    if !t.is_empty() {
                        out.push(t);
                    }
                }
                Block::Shinkyu { rows, labels } => {
                    let after: String = rows
                        .iter()
                        .map(|r| runs_text(&r.after))
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n");
                    let before: String = rows
                        .iter()
                        .map(|r| runs_text(&r.before))
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n");
                    out.push(labels.unwrap_or(crate::ComparisonLabels::AMENDMENT).after.to_string());
                    out.push(after);
                    out.push(labels.unwrap_or(crate::ComparisonLabels::AMENDMENT).before.to_string());
                    out.push(before);
                }
            }
        }
        out.join("\n").trim().to_string()
    }
}

/// 続けて現れる新旧対照表のブロック（ページ・段の切れ目で分かれたもの）を 1 つにつなぐ。
///
/// 後ろのブロックの先頭の行が条の見出し（`（見出し）`・`別表`・`附則`）で始まらなければ、
/// 前のブロックの最後の行（ページの切れ目で途中まで載った条）の続きとしてつなぐ。
// A numbered legal level above an article starts new scope. A reference such
// as 第二章に規定する... is not a declaration of an outline title.
pub(crate) fn outline_heading(line: &str) -> bool {
    const NUMBER: &str = "〇一二三四五六七八九十百千0123456789０１２３４５６７８９";
    let Some(rest) = line.trim().strip_prefix('第') else {
        return false;
    };
    let chars = rest.chars().collect::<Vec<_>>();
    let n = chars.iter().take_while(|c| NUMBER.contains(**c)).count();
    if n == 0 || !chars.get(n).is_some_and(|c| "編章節款目".contains(*c)) {
        return false;
    }
    let mut end = n + 1;
    while chars.get(end) == Some(&'の') {
        let next = chars[end + 1..]
            .iter()
            .take_while(|c| NUMBER.contains(**c))
            .count();
        if next == 0 {
            return false;
        }
        end += 1 + next;
    }
    chars.get(end).is_none_or(|c| c.is_whitespace())
}
fn attach_outline_prefix(rows: &mut Vec<ShinkyuRow>) {
    fn title(runs: &[Run]) -> bool {
        if runs.is_empty() {
            return true;
        }
        if runs.iter().any(|r| r.table.is_some()) {
            return false;
        }
        let text = runs_plain(runs);
        let mut lines = text.lines().filter(|l| !l.trim().is_empty());
        lines.next().is_some_and(outline_heading)
            && !text.contains('。')
            && lines.all(|l| !outline_heading(l) && is_row_heading(l).is_none())
    }
    fn article(runs: &[Run]) -> bool {
        if runs.iter().any(|r| r.table.is_some()) {
            return false;
        }
        let text = runs_plain(runs);
        let mut body = text.trim();
        if body.starts_with('（') {
            let mut depth = 0;
            let mut end = None;
            for (i, c) in body.char_indices() {
                if c == '（' {
                    depth += 1
                } else if c == '）' {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(i + c.len_utf8());
                        break;
                    }
                }
            }
            let Some(end) = end else { return false };
            if is_row_heading(&body[..end]).is_none() {
                return false;
            }
            body = body[end..].trim_start();
        }
        body.lines()
            .next()
            .is_some_and(|l| article_number(l).is_some())
    }
    if rows.len() < 2 {
        return;
    }
    let first = &rows[0];
    let next = &rows[1];
    if first.after_table.is_some()
        || first.before_table.is_some()
        || (first.after.is_empty() && first.before.is_empty())
        || !title(&first.after)
        || !title(&first.before)
        || (!first.after.is_empty() && !article(&next.after))
        || (!first.before.is_empty() && !article(&next.before))
    {
        return;
    }
    let prefix = rows.remove(0);
    let next = &mut rows[0];
    for (dst, mut head) in [
        (&mut next.after, prefix.after),
        (&mut next.before, prefix.before),
    ] {
        if head.is_empty() {
            continue;
        }
        let mut tail = std::mem::take(dst);
        if let (Some(last), Some(first)) = (head.last_mut(), tail.first()) {
            if last.table.is_none() && first.table.is_none() && last.underline == first.underline {
                if !last.text.ends_with('\n') {
                    last.text.push('\n');
                }
                last.text.push_str(&first.text);
                tail.remove(0);
            } else if last.table.is_none() && first.table.is_none() && !last.text.ends_with('\n') {
                last.text.push('\n');
            }
        }
        head.extend(tail);
        *dst = head;
    }
}
fn declared_item_row(row:&ShinkyuRow)->bool{
 let a=runs_plain(&row.after);let b=runs_plain(&row.before);
 let ka=crate::native_parallel_edits::item_row_front(&a);
 let kb=crate::native_parallel_edits::item_row_front(&b);
 (ka==Some(true)||kb==Some(true))&&(ka.is_some()||a.trim().is_empty())&&(kb.is_some()||b.trim().is_empty())
}
fn merge_continued_tables(blocks: Vec<Block>) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    for mut block in blocks {
        // ページの頭の行の改正後が前のページの条の続き（「４　主務大臣は…」）で、改正前が印（「（新設）」）だけなら、
        // 印は次の行（新設の条）のもの。印だけの行が続いた先に改正前の空いた行があれば、印を 1 行ずつ下へずらす。
        if let Block::Shinkyu { rows ,..} = &mut block {
            let continued = |runs: &[Run]| runs.first().and_then(|r| r.text.lines().next()).is_some_and(|l| is_row_heading(l).is_none() && !outline_heading(l));
            let marks = |r: &ShinkyuRow| !only_marks(&runs_plain(&r.before)).is_empty();
            if rows.len() >= 2 && marks(&rows[0]) && continued(&rows[0].after) {
                let j = (1..rows.len()).find(|&j| !marks(&rows[j]));
                if let Some(j) = j.filter(|&j| rows[j].before.is_empty() && !rows[j].after.is_empty()) {
                    for t in (1..=j).rev() {
                        rows[t].before = std::mem::take(&mut rows[t - 1].before);
                    }
                }
            }
        }
        let (Some(Block::Shinkyu { rows: prev, labels: prev_labels }), Block::Shinkyu { rows, labels }) = (out.last_mut(), &block) else {
            out.push(block);
            continue;
        };
        if prev_labels != labels {out.push(block);continue;}
        let mut rows = rows.clone();
        attach_outline_prefix(&mut rows);
        let continues = |runs: &[Run]| {
            runs.first()
                .and_then(|r| r.text.lines().next())
                .is_some_and(|l| is_row_heading(l).is_none() && !outline_heading(l))
        };
        if let (Some(last), Some(first)) = (prev.last_mut(), rows.first()) {
            let cont = (first.after.is_empty() || continues(&first.after)) && (first.before.is_empty() || continues(&first.before));
            let next_item=declared_item_row(last)&&declared_item_row(first);
            if cont && !next_item && (!first.after.is_empty() || !first.before.is_empty()) {
                let first = rows.remove(0);
                append_runs(&mut last.after, first.after);
                append_runs(&mut last.before, first.before);
            }
        }
        prev.extend(rows);
    }
    // ページの切れ目でつないだ表でも、新設の条・項の号やまとめて削った条の行をまとめる（ページごとの行の
    // 対応ではページをまたぐ行が見えない）。
    for block in &mut out {
        if let Block::Shinkyu { rows ,..} = block {
            // 片側だけの行が残れば、つないだ表の全体で号・項・条の単位に分けて組み直す（ページの切れ目の
            // 前後で号がずれて組まれた行）。セルに表のある表は文に戻せないので除く。
            // 前のページの条の続きの行（「附則第四条第五項の…⏎４　…」）の改正前が印だけで、上へ印だけの行が続き、その上に
            // 改正前の空いた新設の条の行があれば、印は 1 行ずつ上のもの。
            {
                // 文の途中から始まる行（「附則第四条第五項の…」は「附則」の見出しではない）。
                let continued = |runs: &[Run]| {
                    runs.first().and_then(|r| r.text.lines().next()).is_some_and(|l| {
                        let t = l.trim();
                        let compact: String = t.chars().filter(|c| !c.is_whitespace()).collect();
                        is_row_heading(l).is_none() && !outline_heading(l) || (compact.starts_with("附則") && compact != "附則" && article_number(t).is_none())
                    })
                };
                let marks = |r: &ShinkyuRow| !only_marks(&runs_plain(&r.before)).is_empty();
                for i in 1..rows.len() {
                    if !(marks(&rows[i]) && !rows[i].after.is_empty() && continued(&rows[i].after)) {
                        continue;
                    }
                    let k = (0..i).rev().find(|&k| !marks(&rows[k]));
                    if let Some(k) = k.filter(|&k| rows[k].before.is_empty() && !rows[k].after.is_empty() && !continued(&rows[k].after)) {
                        for t in k..i {
                            rows[t].before = std::mem::take(&mut rows[t + 1].before);
                        }
                    }
                }
            }
            // セルに表のある行は文に戻せないので、その行で区切った区間ごとに組み直す。
            let plain = |r: &ShinkyuRow| r.after.iter().chain(&r.before).all(|x| x.table.is_none());
            let mut out_rows: Vec<ShinkyuRow> = Vec::new();
            let mut segment: Vec<ShinkyuRow> = Vec::new();
            let flush = |segment: &mut Vec<ShinkyuRow>, out_rows: &mut Vec<ShinkyuRow>| {
                let seg = std::mem::take(segment);
                let texts: Vec<(String, String)> = seg.iter().map(|r| (runs_plain(&r.after), runs_plain(&r.before))).collect();
                let realigned = finish_rows(pair_renumbered(realign_weak_windows(texts.clone(), true)));
                // ページをつないだ後の行でも、番号のずれ・印の見出しで組み直す（ページの切れ目の前後で 1 行ずれた行）。
                let shifted = shift_to_better_partner(texts.clone());
                let realigned = if fewer_one_sided(&shifted, &realigned) { shifted } else { realigned };
                if seg.len() >= 2 && fewer_one_sided(&realigned, &texts) {
                    let cell = |t: String| if t.trim().is_empty() { Vec::new() } else { vec![Run::plain(t)] };
                    out_rows.extend(realigned.into_iter().map(|(a, b)| ShinkyuRow { after: cell(a), before: cell(b), ..Default::default() }));
                } else {
                    out_rows.extend(seg);
                }
            };
            for row in std::mem::take(rows) {
                if plain(&row) {
                    segment.push(row);
                } else {
                    flush(&mut segment, &mut out_rows);
                    out_rows.push(row);
                }
            }
            flush(&mut segment, &mut out_rows);
            *rows = out_rows;
            for planner in [new_item_plan as fn(&[(String, String)]) -> Vec<Option<usize>>, joined_article_plan] {
                let texts: Vec<(String, String)> = rows.iter().map(|r| (runs_plain(&r.after), runs_plain(&r.before))).collect();
                let plan = planner(&texts);
                if plan.iter().all(Option::is_none) {
                    continue;
                }
                let mut merged: Vec<ShinkyuRow> = Vec::new();
                for (row, p) in std::mem::take(rows).into_iter().zip(&plan) {
                    match (p, merged.last_mut()) {
                        (Some(0), Some(last)) => append_rows_side(&mut last.after, row.after),
                        (Some(_), Some(last)) => append_rows_side(&mut last.before, row.before),
                        _ => merged.push(row),
                    }
                }
                *rows = merged;
            }
        }
    }
    out
}

/// セルの文（Run の字をつなぐ）。
fn runs_plain(runs: &[Run]) -> String {
    runs.iter().map(|r| r.text.as_str()).collect()
}

/// セルの後ろに、まとめる行のセルを改行してつなぐ。
fn append_rows_side(dst: &mut Vec<Run>, src: Vec<Run>) {
    if let (Some(last), Some(first)) = (dst.last_mut(), src.first()) {
        if last.table.is_none() && first.table.is_none() && !last.text.ends_with('\n') {
            last.text.push('\n');
        }
    }
    dst.extend(src);
}

/// セルの Run 列に続きをつなぐ。前の文が文末（。）で終わっていなければ改行せずに連結する
/// （ページの切れ目は列の折り返しと同じ）。ページの切れ目で分かれた表（列数が同じ表が続く）は
/// 1 つの表につなぐ。
fn append_runs(dst: &mut Vec<Run>, src: Vec<Run>) {
    let mut src = src.into_iter();
    if let (Some(last), Some(first)) = (dst.last_mut(), src.as_slice().first()) {
        if let (Some(a), Some(b)) = (last.table.as_mut(), first.table.as_ref()) {
            if join_tables(a, b) {
                src.next();
            }
        } else if last.table.is_none() && first.table.is_none() {
            let sep = if cell_text_continues(&last.text, &first.text) { "" } else { "\n" };
            last.text = format!("{}{sep}{}", last.text, first.text);
            src.next();
        }
    }
    dst.extend(src);
}

/// Whether the text `next` of a table cell continued over a page break runs
/// on in the paragraph that `last` ends, without a break between them.
pub fn cell_text_continues(last: &str, next: &str) -> bool {
    let next_line = next.lines().next().unwrap_or("");
    let table_edge = last.ends_with('\u{E001}') || next_line.starts_with('\u{E000}');
    // 「…第」＋「一号イ…」のように語の途中で切れているときは、次が項目の頭に見えても改行しない。
    let mid_word = last.ends_with('第');
    // ページの切れ目では前の列の長さが分からないので、数の形だけで続きか決める。
    let wrapped_number = continues_number(last, next_line) || starts_reference(next_line);
    !(last.ends_with('。') || table_edge || (starts_structural_marker(next_line) && !mid_word && !wrapped_number))
}

/// 表 `b` が表 `a` の続き（列数が同じ）なら `a` の下につなぐ。`b` の先頭行が `a` の先頭行
/// （見出し行）と同じなら、ページごとに繰り返された見出しとして落とす。つないだら true。
fn join_tables(a: &mut NestedTable, b: &NestedTable) -> bool {
    let cols = |t: &NestedTable| t.rows.first().map(|r| r.len()).unwrap_or(0);
    if cols(a) == 0 || cols(a) != cols(b) {
        return false;
    }
    let text = |row: &Vec<Vec<Run>>| row.iter().map(|c| c.iter().map(|r| r.text.as_str()).collect::<String>()).collect::<Vec<_>>();
    let mut skip = usize::from(b.rows.first().map(text) == a.rows.first().map(text));
    // ページの切れ目で行が途中で切れている（前の行が「、」などで終わり、次の行が項目の頭で
    // 始まらない）なら、次の先頭行を前の最後の行の続きとしてセルごとに連結する。
    let lead = |row: &Vec<Vec<Run>>| row.iter().map(|c| c.iter().map(|r| r.text.as_str()).collect::<String>()).find(|t| !t.is_empty()).unwrap_or_default();
    let a_rows = a.rows.len();
    let merged_cells = b.merges.iter().any(|m| m.row == skip) || a.merges.iter().any(|m| m.row + m.rowspan == a_rows);
    if let (Some(last), Some(next)) = (a.rows.last_mut(), b.rows.get(skip)) {
        let tail = lead(last);
        let head = lead(next);
        // 前の行が文末の記号で終わらないだけなら、次の先頭行の頭の欄が空（あふれた欄だけが続く）ときだけ続きとする。
        // 頭の欄にも字があれば別の行（段の切れ目で上下に分かれた表の「35」「36」、「…第二十六条の四第三号」
        // 「…第二十九条の二の三第一号」）。
        let first_empty = next.first().is_none_or(|c| c.iter().all(|r| r.text.trim().is_empty()));
        // どれかの欄が読点で終わる（「…の項、」）なら、その欄が切れている。
        let comma = last.iter().any(|c| c.iter().map(|r| r.text.as_str()).collect::<String>().trim_end().ends_with(['、', '，', ',']));
        let cut = comma || (!tail.ends_with(['。', '）', '」', '〕', '］']) && first_empty);
        // 次の先頭行が行の見出しの記号（認定番号・信号符字）で始まるなら新しい行。
        if !tail.is_empty() && !head.is_empty() && cut && !crate::vertical::starts_item(&head) && !crate::horizontal::row_key(&head) && !merged_cells {
            for (dst, src) in last.iter_mut().zip(next.iter()) {
                let add: String = src.iter().map(|r| r.text.as_str()).collect();
                match dst.last_mut() {
                    Some(r) if r.table.is_none() => r.text.push_str(&add),
                    _ if !add.is_empty() => dst.push(Run::plain(add)),
                    _ => {}
                }
            }
            skip += 1;
        }
    }
    let offset = a.rows.len();
    a.rows.extend(b.rows.iter().skip(skip).cloned());
    a.merges.extend(b.merges.iter().filter(|m| m.row >= skip).map(|m| CellMerge {
        row: m.row - skip + offset,
        ..*m
    }));
    a.seams.extend(b.seams.iter().filter(|&&r| r > skip).map(|r| r - skip + offset));
    true
}

/// 続けて並ぶ表の Run（本文を挟まない）で列数が同じものを 1 つの表につなぐ。
/// The original marker identity remains attached until all source-aware joins finish.
struct TableRun {
    run: Run,
    sources: Vec<usize>,
}
/// An independently certified open source seam joins the *same* cells, even
/// when their text starts with an item number or an earlier cell spans rows.
/// The certificate is positional; this function never inspects vocabulary.
pub(crate) fn join_open_table_row(a: &mut NestedTable, b: &NestedTable) -> bool {
    // Keep source field scalar order, including its style/occurrence tape.
    // If joining logical owners would permute interleaved physical columns,
    // retain the two fully editable page fragments instead. Never borrow an
    // annotation from an equal spelling elsewhere to make a join succeed.
    fn text(t:&NestedTable)->String {
        fn runs(rs:&[Run],out:&mut String){for r in rs{out.extend(r.text.chars().filter(|c|!c.is_whitespace()));if let Some(t)=&r.table{out.push_str(&text(t));}}}
        let mut out=String::new();for row in &t.rows{for cell in row{runs(cell,&mut out);}}out
    }
    let expected=format!("{}{}",text(a),text(b));
    let mut joined=a.clone();
    if !join_open_table_row_inner(&mut joined,b) || text(&joined)!=expected {return false;}
    *a=joined;
    true
}
/// The single-column cell covering (`row`, `col`), merged or not.
fn cell_owner(t: &NestedTable, row: usize, col: usize) -> Option<CellMerge> {
    let covering = t.merges.iter().filter(|m| m.row <= row && row < m.row + m.rowspan && m.col <= col && col < m.col + m.colspan).copied().collect::<Vec<_>>();
    match covering.as_slice() {
        [] => Some(CellMerge {row,col,rowspan:1,colspan:1}),
        [m] if m.colspan == 1 => Some(*m),
        _ => None,
    }
}
/// Joins `b` below `a` across a page break. In each `open` column the source
/// draws no rule between the two pages, so that cell continues. With every
/// column open, `b`'s first row is the rest of `a`'s last row when that keeps
/// the field's text in source order (see [`join_open_table_row`]). Otherwise
/// `b`'s rows stay rows of their own, and each open column whose continuing
/// cell is empty spans the break as one merged cell; a continuing cell with
/// text keeps its row, since moving its text up would reorder the field.
/// With every column open, that row is still the rest of the row before: it
/// is recorded as a seam ([`NestedTable::seams`]) for the writer to fold.
pub(crate) fn join_page_seam(a: &mut NestedTable, b: &NestedTable, open: &[bool]) -> bool {
    if open.iter().all(|o| *o) && join_open_table_row(a, b) {
        return true;
    }
    let na = a.rows.len();
    if na == 0 || b.rows.is_empty() || a.rows.iter().chain(&b.rows).any(|row| row.len() != open.len()) {
        return false;
    }
    let empty = |cell: &Vec<Run>| cell.iter().all(|r| r.table.is_none() && r.text.trim().is_empty());
    let spans = (0..open.len()).filter(|&c| open[c] && empty(&b.rows[0][c])).collect::<Vec<_>>();
    if spans.is_empty() {
        return false;
    }
    let mut joined = a.clone();
    joined.rows.extend(b.rows.iter().cloned());
    let mut shifted = b.merges.iter().map(|m| CellMerge { row: m.row + na, ..*m }).collect::<Vec<_>>();
    for col in spans {
        let (Some(left), Some(right)) = (cell_owner(a, na - 1, col), cell_owner(b, 0, col)) else {
            return false;
        };
        if left.row + left.rowspan != na || right.row != 0 {
            return false;
        }
        joined.merges.retain(|m| !(m.row == left.row && m.col == col));
        shifted.retain(|m| !(m.row == na && m.col == col));
        joined.merges.push(CellMerge { rowspan: left.rowspan + right.rowspan, ..left });
    }
    joined.merges.extend(shifted);
    joined.merges.sort_by_key(|m| (m.row, m.col));
    joined.seams.extend(b.seams.iter().map(|r| r + na));
    if open.iter().all(|o| *o) {
        joined.seams.push(na);
    }
    *a = joined;
    true
}
fn join_open_table_row_inner(a: &mut NestedTable, b: &NestedTable) -> bool {
    let na = a.rows.len();
    let nb = b.rows.len();
    let Some(cols) = a.rows.first().map(Vec::len).filter(|n| *n > 0) else {return false};
    if nb == 0 || a.rows.iter().chain(&b.rows).any(|row| row.len() != cols) {return false;}
    let Some(owners) = (0..cols).map(|col| {
        let left = cell_owner(a,na-1,col)?;
        let right = cell_owner(b,0,col)?;
        (left.row + left.rowspan == na && right.row == 0).then_some((left,right))
    }).collect::<Option<Vec<_>>>() else {return false};
    for (left,right) in owners {
        append_runs(&mut a.rows[left.row][left.col], b.rows[0][right.col].clone());
        a.merges.retain(|m| !(m.row == left.row && m.col == left.col));
        let rowspan = left.rowspan + right.rowspan - 1;
        if rowspan > 1 {a.merges.push(CellMerge{rowspan,..left});}
    }
    a.rows.extend(b.rows.iter().skip(1).cloned());
    a.merges.extend(b.merges.iter().filter(|m|m.row>0).map(|m|CellMerge{row:m.row+na-1,..*m}));
    a.merges.sort_by_key(|m|(m.row,m.col));
    a.seams.extend(b.seams.iter().filter(|&&r|r>0).map(|r|r+na-1));
    true
}
impl TableRun {
    fn legacy(run: Run) -> Self {
        Self {
            run,
            sources: vec![],
        }
    }
}
/// Splits a field before its first row heading line.
fn split_at_row_heading(runs: Vec<TableRun>) -> (Vec<TableRun>, Vec<TableRun>) {
    let mut head = vec![];
    let mut rest = vec![];
    for t in runs {
        if !rest.is_empty() || t.run.table.is_some() {
            if rest.is_empty() { head.push(t) } else { rest.push(t) }
            continue;
        }
        let lines = t.run.text.split('\n').collect::<Vec<_>>();
        let Some(at) = lines.iter().position(|l| is_row_heading(l).is_some() || outline_heading(l)) else {
            head.push(t);
            continue;
        };
        let piece = |text: String| TableRun { run: Run { text, ..t.run.clone() }, sources: t.sources.clone() };
        let before = lines[..at].join("\n");
        if !before.trim().is_empty() {
            head.push(piece(before));
        }
        rest.push(piece(lines[at..].join("\n")));
    }
    (head, rest)
}
/// `runs` ends with a table that the source continues, over a page seam, into
/// the table `next` starts with.
fn seam_continues(
    runs: &[TableRun],
    next: &[TableRun],
    scopes: Option<&crate::native_table_scopes::Scopes>,
) -> bool {
    let (Some(scopes), Some(a), Some(b)) = (scopes, runs.last(), next.first()) else {
        return false;
    };
    a.run.table.is_some()
        && b.run.table.is_some()
        && a.sources.last().zip(b.sources.first()).is_some_and(|(x, y)| scopes.page_seam(*x, *y).is_some())
}
fn join_adjacent_tables(
    runs: Vec<TableRun>,
    scopes: Option<&crate::native_table_scopes::Scopes>,
) -> Vec<Run> {
    let mut out: Vec<TableRun> = vec![];
    for next in runs {
        if let Some(last) = out.last_mut() {
            let permitted = scopes.is_none_or(|s| {
                last.sources
                    .iter()
                    .all(|a| next.sources.iter().all(|b| s.may_join(*a, *b)))
            });
            if permitted {
                if let (Some(a), Some(b)) = (last.run.table.as_mut(), next.run.table.as_ref()) {
                    let ids = last.sources.last().zip(next.sources.first());
                    let open = scopes.is_some_and(|s| ids.is_some_and(|(x,y)|s.continues_open_row(*x,*y)));
                    let seam = scopes.zip(ids).and_then(|(s,(x,y))| s.page_seam(*x,*y));
                    let joined = if open {
                        join_open_table_row(a,b)
                    } else if let Some(seam) = seam {
                        join_page_seam(a, b, seam) || join_tables(a, b)
                    } else {
                        join_tables(a, b)
                    };
                    if joined {
                        last.sources.extend(next.sources);
                        continue;
                    }
                }
            }
        }
        out.push(next);
    }
    out.into_iter().map(|r| r.run).collect()
}
/// Replace source markers without discarding their actual table IDs.
fn splice_tables(runs: Vec<Run>, tables: &[Table]) -> Vec<TableRun> {
    let mut out = vec![];
    for run in runs {
        if run.table.is_some() || !run.text.contains('\u{e000}') {
            out.push(TableRun::legacy(run));
            continue;
        }
        let mut buf = vec![];
        let flush = |buf: &mut Vec<&str>, out: &mut Vec<TableRun>| {
            let text = buf.concat().trim().to_owned();
            if !text.is_empty() {
                out.push(TableRun::legacy(Run::plain(text)));
            }
            buf.clear();
        };
        let mut rest = run.text.as_str();
        while let Some(start) = rest.find('\u{e000}') {
            let Some(len) = rest[start..].find('\u{e001}') else {
                break;
            };
            let end = start + len + '\u{e001}'.len_utf8();
            buf.push(&rest[..start]);
            if let Some((id, t)) =
                parse_table_marker(&rest[start..end]).and_then(|i| tables.get(i).map(|t| (i, t)))
            {
                flush(&mut buf, &mut out);
                out.push(TableRun {
                    run: Run {
                        text: String::new(),
                        underline: false,
                        table: Some(t.to_nested()),
                    },
                    sources: vec![id],
                });
            }
            rest = &rest[end..];
        }
        buf.push(rest);
        flush(&mut buf, &mut out);
    }
    out
}

/// 新旧対照表 1 段を条（別表）ごとの行に分け、改正後/改正前を対応させる。
///
/// 各帯を行見出し（`（…）`の条見出し・`別表`・`附則`）で区切り、見出しテキストの
/// 最長共通部分列(LCS)で対応付ける。共通見出しが揃った条は同じ行に、片側だけの条
/// （新設・削除）はもう一方が空セルの行になる。見出しが揃わない/少ない場合は単一行に
/// フォールバックする（＝従来挙動、退行なし）。
fn align_rows(after_lines: &[&str], before_lines: &[&str]) -> Vec<ShinkyuRow> {
    align_rows_by(after_lines, before_lines, is_row_heading, 2)
        .or_else(|| {
            // 号の番号で分けるより条の書き出しで分けたほうが片側だけの行が少なければ、条の書き出しで分ける
            // （号外第 215 号 372 ページ: ページの頭が前の条の続きで条見出しが 1 つだけ。号を組み替えた条
            // （改正前の一〜四 → 改正後の一（イ〜ニ）・二）を号の番号で組むと、別の号どうしが組になり片側だけの行が残った）。
            let by_item = align_rows_by(after_lines, before_lines, go_or_article_key, 2);
            let by_unit = align_rows_by(after_lines, before_lines, unit_heading, 1);
            match (by_item, by_unit) {
                (Some(item), Some(unit)) if fewer_one_sided(&row_pairs(&unit), &row_pairs(&item)) && one_sided(&row_pairs(&unit)) == 0 => Some(unit),
                (item, unit) => item.or(unit),
            }
        })
        .or_else(|| marks_per_unit(after_lines, before_lines))
        .unwrap_or_else(|| vec![single_row(after_lines, before_lines)])
}

/// 片方の欄が印（「（新設）」）だけで、印の数ともう一方の欄の条・号の書き出しの数が同じなら、1 つずつ組む（号外第 187 号
/// 18 ページ: 改正前の欄は「（新設）」2 つだけで行見出しが無く、新設の第十四条・第十五条が 1 行にまとまっていた）。
fn marks_per_unit(after_lines: &[&str], before_lines: &[&str]) -> Option<Vec<ShinkyuRow>> {
    let joined = |lines: &[&str]| lines.join("\n");
    for (marks_side, text_side) in [(before_lines, after_lines), (after_lines, before_lines)] {
        let marks = only_marks(&joined(marks_side));
        if marks.len() < 2 {
            continue;
        }
        let segs = segment_band(text_side, unit_heading);
        if segs.len() != marks.len() || segs.iter().any(|s| s.heading.is_none()) {
            continue;
        }
        let rows = segs
            .into_iter()
            .zip(marks)
            .map(|(seg, mark)| {
                let (a, b) = if std::ptr::eq(marks_side, before_lines) { (seg.text, mark) } else { (mark, seg.text) };
                ShinkyuRow { after: cell_runs_from_str(&a), before: cell_runs_from_str(&b), ..Default::default() }
            })
            .collect();
        return Some(rows);
    }
    None
}

/// 行の両側の文。
fn row_pairs(rows: &[ShinkyuRow]) -> Vec<(String, String)> {
    rows.iter().map(|r| (runs_plain(&r.after), runs_plain(&r.before))).collect()
}

/// 片側だけの行の数。
fn one_sided(rows: &[(String, String)]) -> usize {
    rows.iter().filter(|r| r.0.trim().is_empty() != r.1.trim().is_empty()).count()
}

/// 行見出しの判定 `heading`（見出しなら対応付けの鍵を返す）で両帯を区切り、LCS で対応付ける。
/// 見出しが両側に 2 つ以上無い、または共通見出しが無ければ `None`。
fn align_rows_by(
    after_lines: &[&str],
    before_lines: &[&str],
    heading: fn(&str) -> Option<String>,
    min_heads: usize,
) -> Option<Vec<ShinkyuRow>> {
    let a = segment_band(after_lines, heading);
    let b = segment_band(before_lines, heading);
    let a_head = a.iter().filter(|s| s.heading.is_some()).count();
    let b_head = b.iter().filter(|s| s.heading.is_some()).count();
    // 見出しが両側に `min_heads` 個以上無いか、分ける所が無ければ行分割しない（条の見出しは
    // 1 つでよい: ページの続きで前の条の続きの後に見出しが 1 つだけ来るときは、続きと見出しの
    // 条の 2 行に分ける。号の番号での分割は誤りやすいので 2 つ以上）。
    if a_head < min_heads || b_head < min_heads || (a.len() < 2 && b.len() < 2) {
        return None;
    }
    let keys_a: Vec<&str> = a.iter().map(|s| s.heading.as_deref().unwrap_or("")).collect();
    let keys_b: Vec<&str> = b.iter().map(|s| s.heading.as_deref().unwrap_or("")).collect();
    let marked = |segs: &[Seg]| -> Vec<bool> { segs.iter().map(|s| !split_trailing_marks(&s.text).1.is_empty()).collect() };
    let aln = lcs_align(&keys_a, &keys_b, &marked(&a), &marked(&b));
    // 共通見出しが 1 つも無ければ対応付け不能としてフォールバック。
    if !aln.iter().any(|(i, j)| i.is_some() && j.is_some()) {
        return None;
    }
    let raw: Vec<(String, String)> = aln
        .into_iter()
        .map(|(ai, bi)| (ai.map(|i| a[i].text.clone()).unwrap_or_default(), bi.map(|j| b[j].text.clone()).unwrap_or_default()))
        .filter(|(after, before)| !(after.trim().is_empty() && before.trim().is_empty()))
        .collect();
    let plain = shift_to_better_partner(finish_rows(pair_renumbered(realign_weak_windows(raw.clone(), false))));
    let units = shift_to_better_partner(finish_rows(pair_renumbered(realign_weak_windows(raw, true))));
    // 号ごとに分けて組み直すと、仕上げた後の片側だけの行が減る（同じなら両側のある行が増える）ときだけ使う。
    let rows = if fewer_one_sided(&units, &plain) { units } else { plain };
    Some(rows.into_iter().map(|(a, b)| ShinkyuRow { after: cell_runs_from_str(&a), before: cell_runs_from_str(&b), ..Default::default() }).collect())
}

/// `a` は `b` より片側だけの行が少ないか（同じ数なら、両側に文のある行が多いか）。
fn fewer_one_sided(a: &[(String, String)], b: &[(String, String)]) -> bool {
    let count = |rs: &[(String, String)]| {
        let one = rs.iter().filter(|r| r.0.trim().is_empty() != r.1.trim().is_empty()).count();
        let both = rs.iter().filter(|r| !r.0.trim().is_empty() && !r.1.trim().is_empty()).count();
        (one, both)
    };
    let ((one_a, both_a), (one_b, both_b)) = (count(a), count(b));
    one_a < one_b || (one_a == one_b && both_a > both_b)
}

/// 対応付けた行を仕上げる（片側だけの行の補い合い・印の配り直し・まとめて削った条や新設の号の行をまとめる）。
fn finish_rows(aligned: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut rows: Vec<(String, String)> = Vec::new();
    for (after, before) in aligned {
        // 片側だけの行が、反対側だけの行のすぐ後に続く（見出しの文言が改正で変わった条）なら
        // 1 行にまとめる。新設の条は改正前の欄にも「（新設）」があるので片側が空にはならない。
        if let Some(prev) = rows.last_mut() {
            let empty = |s: &str| s.trim().is_empty();
            let complement = (empty(&prev.0) && !empty(&prev.1) && !empty(&after) && empty(&before))
                || (!empty(&prev.0) && empty(&prev.1) && empty(&after) && !empty(&before));
            if complement {
                if empty(&prev.0) {
                    prev.0 = after;
                } else {
                    prev.1 = before;
                }
                continue;
            }
        }
        rows.push((after, before));
    }
    // 2 回通す（反対の側の見出しが先に移ってから、印を連れた見出しが同じ見出しの行へ移る）。
    move_trailing_chapter_headings(&mut rows);
    move_trailing_chapter_headings(&mut rows);
    distribute_trailing_marks(&mut rows);
    pair_replaced_article(&mut rows);
    shift_omitted_past_new(&mut rows);
    spread_marks_back(&mut rows);
    move_leading_marks_back(&mut rows);
    let rows = absorb_joined_articles(rows);
    merge_new_item_runs(rows)
}

/// 章・節・款の見出し（「第二章　…」「第十六章の二　…」「第一節　通則」）か。
fn chapter_heading(line: &str) -> bool {
    let t = line.trim();
    t.strip_prefix('第').is_some_and(|rest| {
        let n = rest.chars().take_while(|c| "〇一二三四五六七八九十百".contains(*c)).count();
        n > 0 && rest.chars().nth(n).is_some_and(|c| "章節款".contains(c))
    })
}

/// セルの末尾の章・節・款の見出し（「第二章　南極地域活動計画の確認」）は、その側に文のある次の行（次の条）の
/// 頭へ移す（号外第 196 号 1 ページ: 改正前の「第八条…」「（新設）」「第二章…」が 1 つのセルに入り、「（新設）」が
/// 新設の第八条の二の行へ移らなかった）。
fn move_trailing_chapter_headings(rows: &mut [(String, String)]) {
    let chapter = chapter_heading;
    for i in 0..rows.len() {
        for side in [0, 1] {
            let cell = |r: &(String, String)| if side == 0 { r.0.clone() } else { r.1.clone() };
            let text = cell(&rows[i]);
            let mut lines: Vec<&str> = text.trim_end().lines().collect();
            let mut moved: Vec<&str> = Vec::new();
            loop {
                // 見出しは折り返すことがある（「第四章　環境上の緊急事態等への対応」「に係る措置」）。続きの行は、条・号・
                // 見出し・印で始まらない短い行（2 行まで）。
                let wrapped = |l: &str| {
                    let t = l.trim();
                    t.chars().count() <= 15
                        && !t.starts_with(['第', '（', '〔', '［'])
                        && item_number(t).is_none()
                        && !t.contains("（略）")
                        && unit_heading(t).is_none()
                };
                // 目次の章の行（「第五章　雑則（第四十七条－第五十二条）」）は動かさない。
                if lines.iter().any(|l| l.trim() == "目次") {
                    break;
                }
                // 見出しの後に印の行だけが続くとき（改正前「第四章の二の二　医療計画」「（新設）」…）は、印も次の行へ移す
                // （印は見出しの後の新設の条のもの。号外第 172 号 72 ページ）。
                let mark_line = |l: &str| leading_mark(l.trim()).is_some_and(|m| m.len() == l.trim().len());
                let mut at = lines.len();
                while at > 0 && !chapter(lines[at - 1]) && (mark_line(lines[at - 1]) || (wrapped(lines[at - 1]) && lines.len() - at < 2)) {
                    at -= 1;
                }
                if at == 0 || !chapter(lines[at - 1]) {
                    break;
                }
                let at = at - 1;
                if at == 0 {
                    break;
                }
                let tail: Vec<&str> = lines.split_off(at);
                moved.splice(0..0, tail);
            }
            if moved.is_empty() {
                continue;
            }
            // 印を連れて移すときは、反対の側が同じ見出しで始まる行へ（間の行は印の配り先）。それ以外はその側に文の
            // ある次の行へ。
            let other = |r: &(String, String)| if side == 0 { r.1.clone() } else { r.0.clone() };
            let head = |l: &str| l.trim().split_once('　').map_or(l.trim().to_string(), |(h, _)| h.to_string());
            let carries_marks = moved.iter().any(|l| leading_mark(l.trim()).is_some());
            let same_heading = (i + 1..rows.len()).find(|&j| other(&rows[j]).trim_start().lines().next().is_some_and(|l| chapter(l) && head(l) == head(moved[0])));
            let next_text = (i + 1..rows.len()).find(|&j| !cell(&rows[j]).trim().is_empty());
            let Some(j) = (if carries_marks { same_heading } else { next_text }) else { continue };
            let kept = lines.join("\n");
            let next = format!("{}\n{}", moved.join("\n"), cell(&rows[j]));
            let set = |r: &mut (String, String), v: String| if side == 0 { r.0 = v } else { r.1 = v };
            set(&mut rows[i], kept);
            set(&mut rows[j], next);
        }
    }
}

/// 「附則」などの見出しの後の「（新設）」「（削る）」（いくつか並ぶこともある）は、片側が空の次の行（新設・削った条）
/// のもの。印 1 つを片側が空の行 1 つへ順に移す。
fn distribute_trailing_marks(rows: &mut [(String, String)]) {
    for i in 0..rows.len() {
        for side in [0, 1] {
            let cell = |r: &(String, String)| if side == 0 { r.0.clone() } else { r.1.clone() };
            let empty = rows[i + 1..].iter().take_while(|r| cell(r).trim().is_empty()).count();
            if empty == 0 {
                continue;
            }
            let text = cell(&rows[i]);
            let (keep, marks) = split_trailing_marks(&text);
            if marks.is_empty() {
                continue;
            }
            // 印が空の行より多ければ、余りの（先の）印は元の行に残す。
            let moved = marks.len().min(empty);
            let mut kept: Vec<String> = keep.lines().map(str::to_string).collect();
            kept.extend(marks[..marks.len() - moved].iter().cloned());
            let set = |r: &mut (String, String), v: String| if side == 0 { r.0 = v } else { r.1 = v };
            set(&mut rows[i], kept.join("\n"));
            // 空の行のほうが多ければ、反対の側が条の書き出し（「（見出し）」「第…条　」）の行へ先に配る（新設の条の号の
            // 行は条の行にまとめる。号外第 215 号 75 ページ: 「（新設）」2 つが第八十七条の二とその第一号に付いていた）。
            let other = |r: &(String, String)| if side == 0 { r.1.clone() } else { r.0.clone() };
            let starts_article = |r: &(String, String)| {
                let t = other(r);
                let first = t.trim_start().lines().next().unwrap_or("");
                article_number(first).is_some() || (first.starts_with('（') && is_one_paren(first.trim())) || chapter_heading(first)
            };
            let mut targets: Vec<usize> = (i + 1..i + 1 + empty).filter(|&j| starts_article(&rows[j])).collect();
            if targets.len() != moved {
                targets = (i + 1..i + 1 + moved).collect();
            }
            for (j, m) in targets.into_iter().zip(marks[marks.len() - moved..].iter()) {
                set(&mut rows[j], m.clone());
            }
        }
    }
}

/// 片側だけの行の文が、隣の行の反対の側の文と、その行の同じ側の文よりはっきり似ていれば（2 字の組の Jaccard 係数
/// 0.6 以上で 0.15 以上高いか、0.8 以上で違いが半分以下）、反対の側の文をその行へ移す。移して隣の行が片側だけになれば、その行でも続けて
/// 確かめる（号の挿入・削除で番号が 1 つずつずれた所: 号外第 209 号 55 ページの改正後「八　法第二十七条の三…」は
/// 改正前「七　法第二十七条の三…」と同じ文だが、番号の同じ改正後「七　法第二十六条の四…」と組まれていた。
/// 号外第 206 号 261 ページの改正後の四十二〜四十四と改正前の四十三〜四十五）。反対の側だけの隣の行と文が
/// 似ていれば 1 行にまとめる。
fn shift_to_better_partner(rows: Vec<(String, String)>) -> Vec<(String, String)> {
    let shifted = shift_rows(rows);
    // 移した後に隣り合った、改正後だけの行と改正前だけの行は 1 行にまとめる（[`finish_rows`] と同じ）。
    let empty = |s: &str| s.trim().is_empty();
    let mut rows: Vec<(String, String)> = Vec::new();
    for (after, before) in shifted {
        if let Some(prev) = rows.last_mut() {
            if empty(&prev.1) && !empty(&prev.0) && empty(&after) && !empty(&before) {
                prev.1 = before;
                continue;
            }
            if empty(&prev.0) && !empty(&prev.1) && !empty(&after) && empty(&before) {
                prev.0 = after;
                continue;
            }
        }
        rows.push((after, before));
    }
    // 移した後に空いた行へ、前の行の末尾の印を配り直す。
    distribute_trailing_marks(&mut rows);
    rows
}

fn shift_rows(mut rows: Vec<(String, String)>) -> Vec<(String, String)> {
    // 号・項の番号（「四」「２」「二・三」「十一の二」）。
    let numeral = |n: &str| !n.is_empty() && n.chars().all(|c| "一二三四五六七八九十〇の・〜".contains(c) || c.is_ascii_digit() || ('０'..='９').contains(&c));
    let empty = |s: &str| s.trim().is_empty();
    let sim = |a: &str, b: &str| crate::shinkyu::bigram_jaccard(a, b);
    let side = |r: &(String, String), k: usize| if k == 0 { r.0.clone() } else { r.1.clone() };
    let set = |r: &mut (String, String), k: usize, v: String| if k == 0 { r.0 = v } else { r.1 = v };
    // 印だけのセル（「（略）」「〔同上〕」）は文の似方で動かさない。
    let wordy = |s: &str| s.chars().filter(|c| !c.is_whitespace()).count() >= 12;
    let mut queue: Vec<usize> = (0..rows.len()).collect();
    let mut moves = 0;
    while let Some(r) = queue.pop() {
        if r >= rows.len() || moves > rows.len() * 2 {
            continue;
        }
        let (a, b) = (empty(&rows[r].0), empty(&rows[r].1));
        if a == b {
            continue;
        }
        // 文のある側 k、空の側 o。
        let (k, o) = if b { (0, 1) } else { (1, 0) };
        let text = side(&rows[r], k);
        // 番号と省略の印だけの行（「六　〔略〕」「２　〔同上〕」。新設・削除の印は除く）だけのセル。行の数が同じものどうしを組む。
        let bare = |s: &str| {
            let lines: Vec<&str> = s.trim().lines().collect();
            !lines.is_empty()
                && lines.iter().all(|l| {
                    let t = l.trim();
                    // 号・項の番号（4 字まで）か条の番号（「第五条の二の八」）の後。
                    let rest = t.split_once('　').map_or(t, |(n, r)| if n.chars().count() <= 4 || article_number(t).is_some() { r } else { t }).trim();
                    rest.starts_with(['〔', '（', '［']) && rest.chars().count() <= 8 && ["略", "同上", "同左"].iter().any(|m| rest.contains(m))
                })
        };
        if bare(&text) {
            // 隣の行の反対の側も同じ形の印だけで、隣の行の同じ側が文なら、印どうしを組む（号外第 215 号 72 ページ:
            // 号を加えて繰り下がった改正後「六　〔略〕」「２　〔略〕」と改正前「五　〔同上〕」「２　〔同上〕」。号外第
            // 172 号 63 ページ: 条を加えて繰り下がった改正後「第五条の二の八　〔略〕」と改正前「第五条の二の七　〔同上〕」）。
            let q = [r.wrapping_sub(1), r + 1].into_iter().find(|&q| {
                rows.get(q).is_some_and(|row| {
                    let (other, own) = (side(row, o), side(row, k));
                    bare(&other) && other.trim().lines().count() == text.trim().lines().count() && wordy(&own) && !bare(&own)
                })
            });
            if let Some(q) = q {
                let other = side(&rows[q], o);
                set(&mut rows[r], o, other);
                set(&mut rows[q], o, String::new());
                moves += 1;
                queue.push(q);
            } else if let Some(q) = r.checked_sub(1) {
                // 1 つ上の行の反対の側が、印の行の後に同じ形の省略の印だけの条・号で終われば、その行はこの行の向かい（号外
                // 第 172 号 72 ページ: 改正前「（新設）」「第二条の二　（略）」の後の行は、繰り下がった改正後「第二条の三　（略）」の
                // 向かい）。
                let other = side(&rows[q], o);
                let lines: Vec<&str> = other.trim_end().lines().collect();
                let mark_line = |l: &str| leading_mark(l.trim()).is_some_and(|m| m.len() == l.trim().len());
                if text.trim().lines().count() == 1 && lines.len() >= 2 && bare(lines[lines.len() - 1]) && mark_line(lines[lines.len() - 2]) {
                    set(&mut rows[r], o, lines[lines.len() - 1].to_string());
                    set(&mut rows[q], o, lines[..lines.len() - 1].join("\n"));
                    moves += 1;
                }
            }
            continue;
        }
        // 1 つ上の行の反対の側が印だけ（「（新設）」）で、その行の同じ側が省略の印だけの条（「第六十二条の六　（略）」）、
        // さらに 1 つ上の行の反対の側の末尾が同じ形の省略の印だけの条なら、その条を 1 つ下の行へ、印をこの行へ移す（号外
        // 第 169 号 171 ページ: 条を加えて繰り下がった改正後「第六十二条の六　（略）」は改正前「第六十二条の五　（略）」の
        // 向かいで、改正前の「（新設）」は新設の第六十五条の二の向かい）。
        if r >= 2 {
            let (q, p) = (r - 1, r - 2);
            let marks = only_marks(&side(&rows[q], o));
            let q_own = side(&rows[q], k);
            let p_other = side(&rows[p], o);
            let p_lines: Vec<&str> = p_other.trim_end().lines().collect();
            if !marks.is_empty() && bare(&q_own) && q_own.trim().lines().count() == 1 && p_lines.len() >= 2 && bare(p_lines[p_lines.len() - 1]) {
                let last = p_lines[p_lines.len() - 1].to_string();
                set(&mut rows[p], o, p_lines[..p_lines.len() - 1].join("\n"));
                set(&mut rows[q], o, last);
                set(&mut rows[r], o, marks.join("\n"));
                moves += 1;
                continue;
            }
        }
        // 末尾の省略の印（「［・　同左］」「［・　略］」）の見出し（「・」）。見出しの無い「［略］」は除く。
        let label = |cell: &str| {
            let last = cell.trim_end().lines().last().unwrap_or("").trim().to_string();
            let inner = last.strip_prefix(['［', '〔'])?.strip_suffix(['］', '〕'])?.to_string();
            let rest = ["同左", "同上", "略"].iter().find_map(|m| inner.strip_suffix(m))?.trim().to_string();
            (!rest.is_empty()).then_some(rest)
        };
        if label(&text).is_some() {
            // この行の末尾の省略の印が、前の行の反対の側の末尾の省略の印と同じ見出しなら、この行は前の行の同じ側の
            // 続き（号外第 192 号 18 ページ: 様式の改正で、改正前の欄の「（記載上の注意）…［・　同左］」が前の行から
            // 分かれていた）。
            if let Some(q) = r.checked_sub(1) {
                let (own, other) = (side(&rows[q], k), side(&rows[q], o));
                // 前の行の反対の側に新設・削除の印の行があれば、印の後は新設・削った号の行のもの（号外第 179 号 1 ページ:
                // 改正前「〔新設〕」「〔２〜４　同上〕」は改正後の新設の五の行）。
                let marked = other.lines().any(|l| leading_mark(l.trim()).is_some_and(|m| m.len() == l.trim().len()));
                if !empty(&own) && !marked && label(&text) == label(&other) {
                    set(&mut rows[q], k, format!("{}\n{}", own.trim_end(), text));
                    rows.remove(r);
                    moves += 1;
                    queue = (0..rows.len()).collect();
                    continue;
                }
            }
            // 次の行の反対の側の末尾が同じ見出しの省略の印なら、その文はこの行の向かい（反対の側が 1 行遅れていた。
            // 号外第 192 号 15 ページ: 改正後「…［・　略］」の向かいが、次の行の改正前「…［・　同左］」）。
            if let Some(next) = rows.get(r + 1).map(|row| side(row, o)) {
                if label(&text) == label(&next) && !empty(&side(&rows[r + 1], k)) {
                    set(&mut rows[r], o, next);
                    set(&mut rows[r + 1], o, String::new());
                    moves += 1;
                    queue.push(r + 1);
                    continue;
                }
            }
        }
        // 文の途中から始まる行（ページの切れ目で分かれた条の続き「別表第一）の上欄に…」）へは移さない。
        let first = text.trim_start().lines().next().unwrap_or("");
        let starts_unit = first.starts_with('（')
            || unit_heading(first).is_some_and(|k| k.chars().count() <= 10)
            || section_number(first).is_some()
            || chapter_heading(first)
            || first.split_once('　').is_some_and(|(n, _)| n.chars().count() <= 4 && numeral(n));
        if !wordy(&text) || !starts_unit {
            continue;
        }
        let mut best: Option<(f32, usize)> = None;
        for q in [r.wrapping_sub(1), r + 1] {
            let Some(row) = rows.get(q) else { continue };
            let other = side(row, o);
            if empty(&other) || !wordy(&other) {
                continue;
            }
            let s_new = sim(&text, &other);
            let own = side(row, k);
            let s_old = if empty(&own) { 0.0 } else { sim(&own, &other) };
            // ほとんど同じ文どうし（号外第 209 号: 0.88 と 0.96）は、違いが半分以下になるときも移す。
            let better = (s_new >= 0.6 && s_new >= s_old + 0.15) || (s_new >= 0.8 && 1.0 - s_new <= (1.0 - s_old) * 0.5);
            if better && best.is_none_or(|(s, _)| s_new > s) {
                best = Some((s_new, q));
            }
        }
        let Some((_, q)) = best else {
            // 前の行の反対の側のセルの途中に印（「〔新設〕」）があり、印の後の号・項の番号がこの行にもあれば、印から後を
            // この行へ移す（号外第 167 号 14 ページ: 改正前「二…」「〔新設〕」「２　〔同上〕」の印と２は、改正後の新設の
            // 「四…」「２　…」の行のもの）。
            // 次の行の反対の側のセルが末尾の印（「〔条を加える。〕」）で終わり、印の前の文がこの行の文に似ていれば、
            // 印の前の文はこの行のもので、印は次の行の新設・削った条のもの（号外第 176 号 29 ページ: 改正後の第五条は
            // 改正前の第六条、改正前の「〔条を加える。〕」は改正後の新設の第六条の向かい）。
            if let Some(next) = rows.get(r + 1).map(|row| side(row, o)) {
                let (keep, marks) = split_trailing_marks(&next);
                if !marks.is_empty() && wordy(&keep) && sim(&text, &keep) >= 0.25 && !empty(&side(&rows[r + 1], k)) {
                    set(&mut rows[r], o, keep);
                    set(&mut rows[r + 1], o, marks.join("\n"));
                    moves += 1;
                    continue;
                }
            }
            // この行の後に号どうしの行が続き、その先の行の反対の側が末尾の印（「（新設）」）で終われば、反対の側を
            // 1 行ずつ上へずらし、印をその行に残す（号外第 215 号 223 ページ: 号を 1 つ削り 1 つ加えて全体が 1 つずつ
            // 繰り上がった一覧。号の番号で組むと、改正後の三が片側だけになり、改正前の末尾の「（新設）」が後ろの附則に
            // 付いていた）。ずらした後の文の似方の和が、元より大きく下がらないときだけ。
            {
                let item_cell = |c: &str| c.trim_start().lines().next().is_some_and(|l| l.trim().split_once('　').is_some_and(|(n, _)| n.chars().count() <= 4 && numeral(n)));
                let mut end = r + 1;
                while end < rows.len() && item_cell(&rows[end].0) && item_cell(&rows[end].1) && split_trailing_marks(&side(&rows[end], o)).1.is_empty() {
                    end += 1;
                }
                // 印が号の後ろの別の行（後ろの附則の行など、同じ側が号でない行）へ配られていれば、最後の号の行へ戻す。
                if end < rows.len() && end > r + 1 && !item_cell(&side(&rows[end], k)) {
                    let marks = only_marks(&side(&rows[end], o));
                    if !marks.is_empty() {
                        let last = side(&rows[end - 1], o);
                        set(&mut rows[end - 1], o, format!("{}\n{}", last.trim_end(), marks.join("\n")));
                        set(&mut rows[end], o, String::new());
                        end -= 1;
                    }
                }
                if end < rows.len() && end > r + 1 && item_cell(&side(&rows[end], k)) {
                    let (keep, marks) = split_trailing_marks(&side(&rows[end], o));
                    if !marks.is_empty() && item_cell(&keep) && item_cell(&text) {
                        let shifted: Vec<String> = (r + 1..=end).map(|t| if t == end { keep.clone() } else { side(&rows[t], o) }).collect();
                        let before: f32 = (r + 1..=end).map(|t| sim(&side(&rows[t], k), &if t == end { keep.clone() } else { side(&rows[t], o) })).sum();
                        let after: f32 = (r..end).zip(&shifted).map(|(t, c)| sim(&side(&rows[t], k), c)).sum();
                        if after >= before - 0.1 * (end - r) as f32 {
                            for (t, c) in (r..end).zip(shifted) {
                                set(&mut rows[t], o, c);
                            }
                            set(&mut rows[end], o, marks.join("\n"));
                            moves += 1;
                            continue;
                        }
                    }
                }
            }
            if let Some(q) = r.checked_sub(1) {
                let cell = side(&rows[q], o);
                let lines: Vec<&str> = cell.lines().collect();
                let at = (1..lines.len()).find(|&i| leading_mark(lines[i].trim()).is_some_and(|m| m.len() == lines[i].trim().len()));
                let number = |l: &str| l.trim().split_once('　').map(|(n, _)| n.to_string()).filter(|n| n.chars().count() <= 4 && numeral(n));
                // この行は号・項の書き出し（「四　…」）で始まる。
                let item_row = text.trim_start().lines().next().is_some_and(|l| number(l).is_some());
                if let Some(at) = at.filter(|_| item_row) {
                    // 印の後に文があれば、その頭の号・項の番号がこの行にもあること。
                    let shared = match lines.get(at + 1) {
                        None => true,
                        Some(l) => number(l).is_some_and(|n| text.lines().any(|t| number(t).as_ref() == Some(&n))),
                    };
                    if shared {
                        set(&mut rows[q], o, lines[..at].join("\n"));
                        set(&mut rows[r], o, lines[at..].join("\n"));
                    } else {
                        // 印の後の文が前の行の続きなら、印だけを移す（号外第 215 号 282 ページ: 改正後「一　〔略〕」
                        // 「〔号を削る。〕」「二・三　〔略〕」の印は、削った改正前の「二　…」の向かい）。
                        let rest: Vec<&str> = lines.iter().enumerate().filter(|&(i, _)| i != at).map(|(_, l)| *l).collect();
                        set(&mut rows[q], o, rest.join("\n"));
                        set(&mut rows[r], o, lines[at].to_string());
                    }
                    moves += 1;
                }
            }
            continue;
        };
        let other = side(&rows[q], o);
        set(&mut rows[r], o, other);
        set(&mut rows[q], o, String::new());
        moves += 1;
        if empty(&rows[q].0) && empty(&rows[q].1) {
            rows.remove(q);
            queue = (0..rows.len()).collect();
        } else {
            queue.push(q);
        }
    }
    rows
}

/// 印だけのセルに印がいくつも入り（「（新設）」が 4 つ）、その直前の行の同じ側が空なら、印は直前の新設・
/// 削った条のもの（下の帯の印を読む順で、続く条の印がまとめて最後の条に付いていた）。1 つを残して
/// 前の空の行へ後ろから順に移す。
fn spread_marks_back(rows: &mut [(String, String)]) {
    for i in 0..rows.len() {
        for side in [0, 1] {
            let cell = |r: &(String, String)| if side == 0 { r.0.clone() } else { r.1.clone() };
            let marks = only_marks(&cell(&rows[i]));
            if marks.len() < 2 {
                continue;
            }
            let empty = rows[..i].iter().rev().take_while(|r| cell(r).trim().is_empty()).count();
            let moved = (marks.len() - 1).min(empty);
            if moved == 0 {
                continue;
            }
            let set = |r: &mut (String, String), v: String| if side == 0 { r.0 = v } else { r.1 = v };
            for k in 0..moved {
                set(&mut rows[i - moved + k], marks[k].clone());
            }
            set(&mut rows[i], marks[moved..].join("\n"));
        }
    }
}

/// 改正後だけの行（条を置き換えた「第二十五条の八の四」）の次の行の改正前が、同じ条番号の条で末尾に印（「〔新設〕」）
/// があり、その行の改正後が別の条なら、改正前の条は前の行のもので、印は次の行の新設の条のもの（条の文が置き換わって
/// 似ていないため、次の新設の条と組まれていた）。
fn pair_replaced_article(rows: &mut [(String, String)]) {
    let number = |s: &str| s.trim().lines().take(3).find_map(article_number);
    for i in 1..rows.len() {
        let (prev, cur) = (&rows[i - 1], &rows[i]);
        if prev.0.trim().is_empty() || !prev.1.trim().is_empty() || cur.0.trim().is_empty() {
            continue;
        }
        let (keep, marks) = split_trailing_marks(&cur.1);
        let (Some(a), Some(b), Some(c)) = (number(&prev.0), number(&keep), number(&cur.0)) else { continue };
        if marks.is_empty() || a != b || c == b {
            continue;
        }
        rows[i - 1].1 = keep;
        rows[i].1 = marks.join("\n");
    }
}

/// 改正前の欄で「（新設）」の印が k 個続いた後の「三十七　（略）」が、番号の見出しで改正後の新設の
/// 「三十七　ペルフルオロ…」と組になっていれば、改正前の「三十七」は号の繰り下げで k 行後の改正後の
/// 「四十一　（略）」（改正前の欄が空）のもの。改正前の行を k 行後へ移し、印を新設の k 行へ配る。
fn shift_omitted_past_new(rows: &mut [(String, String)]) {
    let omitted = |s: &str| {
        let first = s.trim().lines().next().unwrap_or("");
        first.split_once('　').is_some_and(|(_, rest)| matches!(rest.trim(), "（略）" | "略" | "［略］"))
    };
    for i in 1..rows.len() {
        if !omitted(&rows[i].1) || omitted(&rows[i].0) {
            continue;
        }
        let (keep, marks) = split_trailing_marks(&rows[i - 1].1);
        let k = marks.len();
        if k == 0 || i + k >= rows.len() || !rows[i + 1..=i + k].iter().all(|r| r.1.trim().is_empty()) || !omitted(&rows[i + k].0) {
            continue;
        }
        rows[i + k].1 = std::mem::take(&mut rows[i].1);
        rows[i - 1].1 = keep;
        for (r, m) in rows[i..i + k].iter_mut().zip(marks) {
            r.1 = m;
        }
    }
}

/// セルの頭の印（「（新設）」「（削る。）」）の後に文が続き、前の行の同じ側が空なら、印は前の行（新設・削った
/// 条）のもの（下の帯の印が次の条の文の頭に付いていた）。
fn move_leading_marks_back(rows: &mut [(String, String)]) {
    for i in 1..rows.len() {
        for side in [0, 1] {
            let cell = |r: &(String, String)| if side == 0 { r.0.clone() } else { r.1.clone() };
            if !cell(&rows[i - 1]).trim().is_empty() {
                continue;
            }
            let text = cell(&rows[i]);
            let lines: Vec<&str> = text.lines().collect();
            let k = lines.iter().take_while(|l| !l.trim().is_empty() && !only_marks(l).is_empty()).count();
            if k == 0 || k == lines.len() {
                continue;
            }
            let (marks, rest) = (lines[..k].join("\n"), lines[k..].join("\n"));
            let set = |r: &mut (String, String), v: String| if side == 0 { r.0 = v } else { r.1 = v };
            set(&mut rows[i - 1], marks);
            set(&mut rows[i], rest);
        }
    }
}

/// まとめて削った条（改正後「第十二条及び第十三条　削除」）の行の次に、反対の側だけに 2 つ目の条
/// （改正前「第十三条　削除」）の行があれば、同じ行にまとめる。
fn absorb_joined_articles(rows: Vec<(String, String)>) -> Vec<(String, String)> {
    let plan = joined_article_plan(&rows);
    apply_merge_plan(rows, &plan)
}

/// [`absorb_joined_articles`] で前の行にまとめる行（まとめる側。0: 改正後）。
fn joined_article_plan(rows: &[(String, String)]) -> Vec<Option<usize>> {
    // まとめて削った条の最後の条と、範囲（「から…まで」）か。
    let last_of = |text: &str| -> Option<(String, bool)> {
        let first = text.trim().lines().next()?;
        article_number(first)?;
        let (rest, range) = match first.split_once("及び") {
            Some((_, r)) => (r, false),
            None => (first.split_once("から")?.1, true),
        };
        let (head, _) = rest.split_once('\u{3000}')?;
        article_number(&format!("{}\u{3000}削除", head.trim_end_matches("まで"))).map(|k| (k, range))
    };
    // 行の条（見出し「（…）」の後の条の書き出し）。
    let first_key = |t: &str| t.trim().lines().take(3).find_map(article_number);
    let mut plan = Vec::with_capacity(rows.len());
    // まとめている行の側（0: 改正後に「及び」の書き出し）と、最後の条・範囲か。
    let mut open: Option<(usize, String, bool)> = None;
    for (after, before) in rows {
        if let Some((side, last, range)) = open.clone() {
            let (other_empty, text, into) = if side == 0 { (after.trim().is_empty(), before, 1) } else { (before.trim().is_empty(), after, 0) };
            let key = first_key(text);
            if other_empty && (key.as_deref() == Some(last.as_str()) || (range && key.is_some())) {
                plan.push(Some(into));
                open = (key.as_deref() != Some(last.as_str())).then_some((side, last, range));
                continue;
            }
        }
        open = last_of(after).map(|(k, r)| (0, k, r)).or_else(|| last_of(before).map(|(k, r)| (1, k, r)));
        plan.push(None);
    }
    plan
}

/// 号の番号（「一」〜「二十」）。
fn item_number(text: &str) -> Option<u32> {
    let head: String = text.trim_start().chars().take_while(|c| "一二三四五六七八九十".contains(*c)).collect();
    let rest = text.trim_start()[head.len()..].chars().next();
    if head.is_empty() || !matches!(rest, Some('　') | Some(' ')) {
        return None;
    }
    let digit = |c: char| "一二三四五六七八九".find(c).map(|i| i as u32 / 3 + 1);
    let cs: Vec<char> = head.chars().collect();
    match cs.as_slice() {
        [a] if *a == '十' => Some(10),
        [a] => digit(*a),
        ['十', b] => digit(*b).map(|d| 10 + d),
        [a, '十'] => digit(*a).map(|d| d * 10),
        [a, '十', b] => Some(digit(*a)? * 10 + digit(*b)?),
        _ => None,
    }
}

/// 改正前の欄が印 1 つ（「（新設）」）の行の後に、改正前の欄が空で改正後の欄が、印の行の最後の号に続く番号
/// （印の行が「一　…」なら「二　…」、新設の条の書き出しで終わるなら「一　…」）の行が続けば、新設の項・条の号
/// なので 1 つの行にまとめる（新設の項の号ごとに行が分かれ、改正前の欄の空いた行になっていた）。
fn merge_new_item_runs(rows: Vec<(String, String)>) -> Vec<(String, String)> {
    let plan = new_item_plan(&rows);
    let rows = apply_merge_plan(rows, &plan);
    // 削った条・項（改正後の欄が「（削る）」）の改正前の号も同じく 1 つの行にまとめる（号外第 215 号 75 ページの
    // 第八十五条の二）。左右を入れ替えて同じ計画を立てる。
    let swapped: Vec<(String, String)> = rows.iter().map(|(a, b)| (b.clone(), a.clone())).collect();
    let plan: Vec<Option<usize>> = new_item_plan(&swapped).into_iter().map(|p| p.map(|side| 1 - side)).collect();
    let rows = apply_merge_plan(rows, &plan);
    apply_merge_plan(rows.clone(), &items_without_counterpart_plan(&rows))
}

/// 片側だけの号の行が続き、その前の行の反対の側に号が 1 つも無ければ（号を立てずに書いていた文を号に分けた）、
/// 号の行を前の行にまとめる（号外第 215 号 303 ページ: 改正前の第一の一の三は 1 つの文、改正後は一・二の号）。
fn items_without_counterpart_plan(rows: &[(String, String)]) -> Vec<Option<usize>> {
    let empty = |s: &str| s.trim().is_empty();
    let has_items = |s: &str| s.lines().any(|l| item_number(l).is_some());
    let mut plan = vec![None; rows.len()];
    let cell = |r: &(String, String), side: usize| if side == 0 { r.0.clone() } else { r.1.clone() };
    let mut anchor: Option<(usize, usize)> = None; // (行, 号の側)
    for i in 0..rows.len() {
        let one = |side: usize| !empty(&cell(&rows[i], side)) && empty(&cell(&rows[i], 1 - side)) && item_number(&cell(&rows[i], side)).is_some();
        if let Some((_, side)) = anchor.filter(|&(_, side)| one(side)) {
            plan[i] = Some(side);
            continue;
        }
        anchor = None;
        for side in [0, 1] {
            if i + 1 < rows.len() && !empty(&cell(&rows[i], side)) && !empty(&cell(&rows[i], 1 - side)) && !has_items(&cell(&rows[i], 1 - side)) {
                let next = &rows[i + 1];
                if !empty(&cell(next, side)) && empty(&cell(next, 1 - side)) && item_number(&cell(next, side)).is_some() {
                    anchor = Some((i, side));
                }
            }
        }
    }
    plan
}

/// [`merge_new_item_runs`] で前の行にまとめる行（まとめる側。0: 改正後）。
fn new_item_plan(rows: &[(String, String)]) -> Vec<Option<usize>> {
    let mut plan = Vec::with_capacity(rows.len());
    // 今まとめている行の、最後の号の番号。
    let mut open: Option<u32> = None;
    // 直前の行の改正前の欄が印だけ（新設の条・項）か。
    let mut in_new = false;
    // 号・項の書き出し（「三　」「２　」）。条の見出し・条の書き出しではない。
    let sub_item = |t: &str| {
        let t = t.trim_start();
        item_number(t).is_some() || t.chars().next().is_some_and(|c| ('２'..='９').contains(&c)) && t.chars().nth(1) == Some('　')
    };
    for (after, before) in rows {
        if let (Some(n), true) = (open, before.trim().is_empty()) {
            if item_number(after) == Some(n + 1) {
                plan.push(Some(0));
                open = Some(n + 1);
                continue;
            }
        }
        // 新設の条・項の行の後に、改正前の欄が空で号・項から書き出す行が続けば、印が足りずに分かれた新設の
        // 条・項の続き。
        if in_new && before.trim().is_empty() && sub_item(after) {
            plan.push(Some(0));
            open = None;
            continue;
        }
        in_new = !only_marks(before).is_empty();
        // 印の行の改正後の欄の最後の号の番号（その後に新設の条の書き出しがあれば 0。号はその条の号から始まる）。
        let last_item = after.lines().fold(None, |n, line| {
            // 横書きの「第145条の７」も条の書き出し。
            let arabic = line.trim_start().strip_prefix('第').is_some_and(|r| {
                let digits = r.chars().take_while(|c| c.is_ascii_digit() || ('０'..='９').contains(c)).count();
                digits > 0 && r.chars().nth(digits) == Some('条')
            });
            if article_number(line).is_some() || arabic {
                Some(0)
            } else {
                item_number(line).or(n)
            }
        });
        open = if only_marks(before).len() == 1 { last_item } else { None };
        plan.push(None);
    }
    plan
}

/// 前の行にまとめる計画を文字列の行に当てる（まとめる側の文を前の行の同じ側の後ろにつなぐ）。
fn apply_merge_plan(rows: Vec<(String, String)>, plan: &[Option<usize>]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for ((after, before), p) in rows.into_iter().zip(plan) {
        match (p, out.last_mut()) {
            (Some(side), Some(last)) => {
                let (cell, text) = if *side == 0 { (&mut last.0, after) } else { (&mut last.1, before) };
                *cell = format!("{}\n{}", cell.trim_end(), text);
            }
            _ => out.push((after, before)),
        }
    }
    out
}

/// セルが印（「（新設）」「（削る）」など）だけなら、その印の列（1 行に並ぶものも分ける）。印以外があれば空。
fn only_marks(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut rest = line.trim();
        while let Some(m) = leading_mark(rest) {
            out.push(m.to_string());
            rest = rest[m.len()..].trim_start();
        }
        if !rest.is_empty() {
            return Vec::new();
        }
    }
    out
}

/// 片側だけの行が続くところで、号・条の番号を除いた書き出しが同じ改正後の行と改正前の行を、順序を
/// 保って 1 行にまとめる。号の繰り下げ（改正後「十八　特定非上場会社…」と改正前「二十二　特定非上場会社…」）
/// では番号の見出しが揃わず、どちらも片側だけの行になっていた。
fn pair_renumbered(rows: Vec<(String, String)>) -> Vec<(String, String)> {
    let empty = |s: &str| s.trim().is_empty();
    let one_side = |r: &(String, String)| empty(&r.0) != empty(&r.1);
    let mut out: Vec<(String, String)> = Vec::new();
    let mut i = 0;
    while i < rows.len() {
        if !one_side(&rows[i]) {
            out.push(rows[i].clone());
            i += 1;
            continue;
        }
        let end = (i..rows.len()).find(|&k| !one_side(&rows[k])).unwrap_or(rows.len());
        let seg = &rows[i..end];
        let a: Vec<&str> = seg.iter().filter(|r| !empty(&r.0)).map(|r| r.0.as_str()).collect();
        let b: Vec<&str> = seg.iter().filter(|r| !empty(&r.1)).map(|r| r.1.as_str()).collect();
        // 新設・削った条の印（「（新設）」「〔条を加える。〕」）だけの行がある所では、条番号が同じでも別の条のことが
        // ある（新設の条が前に入り、元の条が繰り下がった）ので、条番号では組まない。
        let marked = seg.iter().any(|r| !only_marks(&r.0).is_empty() || !only_marks(&r.1).is_empty());
        let aln = lcs_align_by(a.len(), b.len(), |x, y| same_opening(a[x], b[y]) || (!marked && same_article_alike(a[x], b[y])));
        if a.is_empty() || b.is_empty() || !aln.iter().any(|(x, y)| x.is_some() && y.is_some()) {
            out.extend(seg.iter().cloned());
        } else {
            for (x, y) in aln {
                out.push((x.map(|x| a[x].to_string()).unwrap_or_default(), y.map(|y| b[y].to_string()).unwrap_or_default()));
            }
        }
        i = end;
    }
    out
}

/// 確かに組になった行（両側に文があり、2 字の組の Jaccard 係数 0.4 以上）の間で、片側だけの行のある所を、
/// 文の似方で組み直す。号の繰り下げ（改正後「十八　特定非上場会社…」、改正前「二十二　特定非上場会社…」）では
/// 番号で組むと別の号どうしが組になり、片側だけの行が離れた所にいくつも残っていた。組み直して片側だけの行が
/// 減るときだけ使う。
/// `units` なら、窓を号・項・条と印の単位に分けて組み直すことも試す（[`realign_by_units`]）。
fn realign_weak_windows(rows: Vec<(String, String)>, units: bool) -> Vec<(String, String)> {
    let empty = |s: &str| s.trim().is_empty();
    let sim = |a: &str, b: &str| crate::shinkyu::bigram_jaccard(a, b);
    let confident = |r: &(String, String)| !empty(&r.0) && !empty(&r.1) && sim(&r.0, &r.1) >= 0.4;
    // 番号を除いた書き出しが印だけ（「〔略〕」「〔同上〕」）の号。
    let bare_mark = |s: &str| {
        let first = s.trim().lines().next().unwrap_or("");
        first.split_once('　').is_some_and(|(_, rest)| {
            let r = rest.trim();
            r.starts_with(['〔', '（', '［']) && r.chars().count() <= 6 && s.trim().lines().count() == 1
        })
    };
    let eq = |a: &str, b: &str| same_opening(a, b) || sim(a, b) >= 0.5 || (bare_mark(a) && bare_mark(b)) || same_article_alike(a, b) || same_caption(a, b);
    let one_sided = |rs: &[(String, String)]| rs.iter().filter(|r| empty(&r.0) != empty(&r.1)).count();
    let mut out: Vec<(String, String)> = Vec::new();
    let mut i = 0;
    while i < rows.len() {
        if confident(&rows[i]) {
            out.push(rows[i].clone());
            i += 1;
            continue;
        }
        let end = (i..rows.len()).find(|&k| confident(&rows[k])).unwrap_or(rows.len());
        let window = &rows[i..end];
        let a: Vec<&str> = window.iter().filter(|r| !empty(&r.0)).map(|r| r.0.as_str()).collect();
        let b: Vec<&str> = window.iter().filter(|r| !empty(&r.1)).map(|r| r.1.as_str()).collect();
        let aln = lcs_align_by(a.len(), b.len(), |x, y| eq(a[x], b[y]));
        let realigned: Vec<(String, String)> = aln
            .into_iter()
            .map(|(x, y)| (x.map(|x| a[x].to_string()).unwrap_or_default(), y.map(|y| b[y].to_string()).unwrap_or_default()))
            .collect();
        let chosen: Vec<(String, String)> = if one_sided(window) > 0 && one_sided(&realigned) < one_sided(window) { realigned } else { window.to_vec() };
        // 号ごとに分けて組み直すと片側だけの行がさらに減る（同じなら両側のある行が増える）なら、そちらを使う
        // （直前の行の末尾の印も含める）。
        let peeled = out.last().map(|r| (split_trailing_marks(&r.0), split_trailing_marks(&r.1)));
        if units && one_sided(&chosen) > 0 {
            if let Some((rows, (after_used, before_used))) = realign_by_units(window, peeled.as_ref()) {
                if fewer_one_sided(&rows, &chosen) {
                    // 直前の行の末尾の印は組み直した行へ移したので、直前の行からは除く。
                    if let (Some(last), Some(((after_keep, _), (before_keep, _)))) = (out.last_mut(), peeled) {
                        if after_used {
                            last.0 = after_keep;
                        }
                        if before_used {
                            last.1 = before_keep;
                        }
                    }
                    out.extend(rows);
                    i = end;
                    continue;
                }
            }
        }
        out.extend(chosen);
        i = end;
    }
    out
}

/// 号・項・条の書き出しと、印だけの行で区切る鍵（[`realign_by_units`] の単位）。
fn unit_key(line: &str) -> Option<String> {
    let t = line.trim();
    if !only_marks(t).is_empty() || starts_with_spaced(t, "別表") || starts_with_spaced(t, "附則") {
        return Some(t.to_string());
    }
    if let Some(k) = article_number(t).or_else(|| go_heading_key(t)) {
        return Some(k);
    }
    // 号の範囲（「八〜十四　〔略〕」「一・二　（略）」）と項の番号（「２　」）。
    let (head, rest) = t.split_once('\u{3000}')?;
    let kanji = |s: &str| !s.is_empty() && s.chars().all(|c| "一二三四五六七八九十".contains(c));
    let range = head.split_once(['〜', '・']).is_some_and(|(x, y)| kanji(x) && kanji(y));
    let para = !head.is_empty() && head.chars().all(|c| ('０'..='９').contains(&c)) && head != "１";
    (range || para).then(|| format!("{head}\u{3000}{}", rest.chars().take(1).collect::<String>()))
}

/// 直前の行の両側の (印を除いた残り, 末尾の印)。
type PeeledMarks = ((String, Vec<String>), (String, Vec<String>));

/// 組み直した行と、直前の行の印を使ったか（改正後・改正前）。
type UnitRows = (Vec<(String, String)>, (bool, bool));

/// 窓の行を号・項・条の書き出しと印（「〔号を加える。〕」）で単位に分け、文の似た単位どうし（重み 3）と、
/// 印と反対の側の文（重み 1）を、重みの和が最大になるよう順序を保って組む。号を加えて番号が繰り下がった表では、
/// 1 つのセルに号と印がいくつも入り、セル単位では組めなかった。`peeled` の印は窓の頭に足す。
fn realign_by_units(window: &[(String, String)], peeled: Option<&PeeledMarks>) -> Option<UnitRows> {
    let split = |s: &str| -> Vec<String> {
        let lines: Vec<&str> = s.lines().collect();
        segment_band(&lines, unit_key).into_iter().map(|seg| seg.text).collect()
    };
    let (mut a, mut b): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    let mut used = (false, false);
    if let Some(((_, after_marks), (_, before_marks))) = peeled {
        used = (!after_marks.is_empty(), !before_marks.is_empty());
        a.extend(after_marks.iter().cloned());
        b.extend(before_marks.iter().cloned());
    }
    for r in window {
        a.extend(split(&r.0));
        b.extend(split(&r.1));
    }
    if a.is_empty() || b.is_empty() || a.len() + b.len() > 400 {
        return None;
    }
    // 番号を除いた書き出しが印だけ（「五　〔略〕」「二　〔同上〕」）の号。
    let bare_mark = |s: &str| {
        let t = s.trim();
        t.lines().count() == 1
            && t.split_once('\u{3000}').is_some_and(|(_, r)| {
                let r = r.trim();
                r.starts_with(['〔', '（', '［']) && r.chars().count() <= 6
            })
    };
    let mark = |s: &str| !only_marks(s).is_empty();
    let score = |x: &str, y: &str| -> u32 {
        match (mark(x), mark(y)) {
            (true, true) => 0,
            (true, false) | (false, true) => 1,
            _ if same_opening(x, y) || crate::shinkyu::bigram_jaccard(x, y) >= 0.5 || (bare_mark(x) && bare_mark(y)) || same_article_alike(x, y) || same_caption(x, y) => 3,
            _ => 0,
        }
    };
    let (n, m) = (a.len(), b.len());
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for x in (0..n).rev() {
        for y in (0..m).rev() {
            let s = score(&a[x], &b[y]);
            let diag = if s > 0 { dp[x + 1][y + 1] + s } else { 0 };
            dp[x][y] = diag.max(dp[x + 1][y]).max(dp[x][y + 1]);
        }
    }
    let mut rows = Vec::new();
    let (mut x, mut y) = (0, 0);
    while x < n && y < m {
        let s = score(&a[x], &b[y]);
        if s > 0 && dp[x][y] == dp[x + 1][y + 1] + s {
            rows.push((a[x].clone(), b[y].clone()));
            x += 1;
            y += 1;
        } else if dp[x + 1][y] >= dp[x][y + 1] {
            rows.push((a[x].clone(), String::new()));
            x += 1;
        } else {
            rows.push((String::new(), b[y].clone()));
            y += 1;
        }
    }
    rows.extend(a[x..].iter().map(|t| (t.clone(), String::new())));
    rows.extend(b[y..].iter().map(|t| (String::new(), t.clone())));
    Some((rows, used))
}

/// 条番号が同じで、文が似ている（2 字の組の Jaccard 係数 0.3 以上）か。条の見出しが改正で変わった条
/// （「（審判手続調書の形式的記載事項）第二十五条」→「（審判手続に係る電子調書の形式的記録事項等）第二十五条」）は
/// 見出しの鍵がそろわず、どちらも片側だけの行になっていた。
fn same_article_alike(a: &str, b: &str) -> bool {
    let number = |s: &str| s.trim().lines().take(3).find_map(article_number);
    // 条の文が印だけ（「第二十五条の四　〔同上〕」「第五条　（略）」。見出しだけ改めた条）なら、条番号だけで組む。
    let marker_only = |s: &str| {
        let lines: Vec<&str> = s.trim().lines().collect();
        let body = lines.iter().find(|l| article_number(l).is_some()).and_then(|l| l.split_once('\u{3000}')).map(|(_, r)| r.trim());
        lines.len() <= 3 && body.is_some_and(|r| matches!(r, "〔同上〕" | "〔略〕" | "（略）" | "［同上］" | "［同左］" | "［略］" | "削除"))
    };
    matches!((number(a), number(b)), (Some(x), Some(y)) if x == y)
        && (crate::shinkyu::bigram_jaccard(a, b) >= 0.3 || marker_only(a) || marker_only(b))
}

/// 条の見出し（「（雑則）」）が同じ条か（条番号が繰り上がった「第九条」→「第八条」）。
fn same_caption(a: &str, b: &str) -> bool {
    let caption = |s: &str| {
        let first = s.trim().lines().next().unwrap_or("").trim();
        let ok = first.starts_with('（') && first.ends_with('）') && first.chars().count() >= 4 && is_one_paren(first) && leading_mark(first).is_none();
        let article = s.trim().lines().nth(1).and_then(article_number);
        (ok && article.is_some()).then(|| first.to_string())
    };
    matches!((caption(a), caption(b)), (Some(x), Some(y)) if x == y)
}

/// 号・条の番号（「十八　」「第二十条　」）を除いた書き出し 10 字。
fn opening_of(s: &str) -> Vec<char> {
    let first = s.trim().lines().next().unwrap_or("");
    let rest = first.trim_start_matches(|c: char| "第一二三四五六七八九十百千条の0123456789０１２３４５６７８９".contains(c));
    rest.trim_start().chars().filter(|c| !c.is_whitespace()).take(10).collect()
}

/// 号・条の番号（「十八　」「第二十条　」）を除いた書き出しが 10 字以上同じか（「〔同上〕」などの印だけの行は除く）。
fn same_opening(a: &str, b: &str) -> bool {
    let (x, y) = (opening_of(a), opening_of(b));
    x.len() >= 10 && x == y && !x.starts_with(&['〔', '（', '［'])
}

/// [`lcs_align`] の、要素の一致を `eq(i, j)` で決める版。
fn lcs_align_by(n: usize, m: usize, eq: impl Fn(usize, usize) -> bool) -> Vec<(Option<usize>, Option<usize>)> {
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if eq(i, j) { dp[i + 1][j + 1] + 1 } else { dp[i + 1][j].max(dp[i][j + 1]) };
        }
    }
    let mut res = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if eq(i, j) && dp[i][j] == dp[i + 1][j + 1] + 1 {
            res.push((Some(i), Some(j)));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            res.push((Some(i), None));
            i += 1;
        } else {
            res.push((None, Some(j)));
            j += 1;
        }
    }
    res.extend((i..n).map(|i| (Some(i), None)));
    res.extend((j..m).map(|j| (None, Some(j))));
    res
}

/// 文字列の頭の、新設・削った条などの印（「（新設）」「〔削る〕」「〔号を加える。〕」「〔項を削る。〕」）。
fn leading_mark(text: &str) -> Option<&str> {
    const MARKS: [&str; 7] = ["（新設）", "〔新設〕", "［新設］", "（削る）", "〔削る〕", "［削る］", "（削る。）"];
    if let Some(m) = MARKS.iter().find(|m| text.starts_with(**m)) {
        return Some(&text[..m.len()]);
    }
    // 「〔号を加える。〕」「〔項を削る。〕」「〔条を加える。〕」など（〔 の後 8 字以内で「を加える。」「を削る。」）。
    let close = if text.starts_with('［') { '］' } else { '〕' };
    let body = text.strip_prefix(['〔', '［'])?;
    let end = body.find(close)?;
    let inner = &body[..end];
    let ok = (inner.ends_with("を加える。") || inner.ends_with("を削る。")) && inner.chars().count() <= 12;
    ok.then(|| &text[..'〔'.len_utf8() + end + close.len_utf8()])
}

/// セルの末尾の、印だけの行（「（新設）」「〔新設〕〔新設〕」など）の印を分ける。`(残り, 印)`。
fn split_trailing_marks(text: &str) -> (String, Vec<String>) {
    let mut lines: Vec<&str> = text.trim_end().lines().collect();
    let mut marks: Vec<String> = Vec::new();
    while let Some(last) = lines.last() {
        let mut rest = last.trim();
        let mut found: Vec<String> = Vec::new();
        while let Some(m) = leading_mark(rest) {
            found.push(m.to_string());
            rest = rest[m.len()..].trim_start();
        }
        if found.is_empty() || !rest.is_empty() || lines.len() == 1 {
            break;
        }
        lines.pop();
        found.extend(marks);
        marks = found;
    }
    (lines.join("\n"), marks)
}

/// 文字列（複数行）を列折り返し結合してセルの Run 列にする。
fn cell_runs_from_str(text: &str) -> Vec<Run> {
    let lines: Vec<&str> = text.lines().collect();
    cell_runs(&lines)
}

fn single_row(after_lines: &[&str], before_lines: &[&str]) -> ShinkyuRow {
    ShinkyuRow {
        after: cell_runs(after_lines),
        before: cell_runs(before_lines),
        ..Default::default()
    }
}

/// 帯の 1 セグメント（行見出し＋本文、または先頭の見出し無し前置き）。
struct Seg {
    heading: Option<String>,
    text: String,
}

/// 帯テキストを行見出しで区切る。各セグメントは見出し行から次の見出し行の手前まで。
/// 先頭の見出し無し部分は `heading=None` の前置きセグメントになる。
fn segment_band(lines: &[&str], is_heading: fn(&str) -> Option<String>) -> Vec<Seg> {
    let mut segs: Vec<Seg> = Vec::new();
    let mut heading: Option<String> = None;
    let mut cur: Vec<&str> = Vec::new();
    for &line in lines {
        // 「（見出し）」（折り返して複数行のこともある）のすぐ後の「第○条　…」は見出しと同じ行。
        let caption: String = cur.iter().map(|l| l.trim()).collect();
        let under_caption = article_number(line).is_some() && is_one_paren(&caption);
        // 帯の先頭の「（見出し）」の後の条は、見出しと同じ行のまま条の鍵を付ける。
        if under_caption && heading.is_none() && segs.is_empty() {
            heading = is_heading(line);
        }
        if let Some(key) = is_heading(line).filter(|_| !under_caption) {
            // 条の書き出しの直前の「（見出し）」（折り返して複数行のこともある）は新しい行へ移す。
            let mut carried: Vec<&str> = Vec::new();
            if article_number(line).is_some() && cur.last().is_some_and(|l| l.trim().ends_with('）')) {
                let mut k = cur.len();
                while k > 0 {
                    k -= 1;
                    let tail: String = cur[k..].iter().map(|l| l.trim()).collect();
                    if tail.starts_with('（') {
                        if k > 0 && tail.chars().filter(|c| *c == '（').count() == 1 {
                            carried = cur.split_off(k);
                        }
                        break;
                    }
                }
            }
            if !cur.is_empty() {
                let text = cur.join("\n").trim().to_string();
                if !text.is_empty() {
                    segs.push(Seg { heading: heading.take(), text });
                }
                cur.clear();
            }
            heading = Some(key);
            cur.extend(carried);
        }
        cur.push(line);
    }
    if !cur.is_empty() {
        let text = cur.join("\n").trim().to_string();
        if !text.is_empty() {
            segs.push(Seg { heading, text });
        }
    }
    segs
}

/// 全体が 1 つの「（…）」か（中の括弧は入れ子で数える）。「（見出し）…本文…（見出し）」は違う。
fn is_one_paren(s: &str) -> bool {
    let mut depth = 0usize;
    let n = s.chars().count();
    for (i, c) in s.chars().enumerate() {
        match c {
            '（' => depth += 1,
            '）' => {
                depth = depth.saturating_sub(1);
                if depth == 0 && i + 1 < n {
                    return false;
                }
            }
            _ if depth == 0 => return false,
            _ => {}
        }
    }
    n > 0 && depth == 0
}

/// 行見出し（新旧対照表の 1 行の先頭）なら、その行（対応付けの鍵）を返す。
/// - `別表` / `附則` 始まり
/// - 単一の `（…）` 見出し行（中身 3 文字以上、途中に `）` を含まない）。`（略）`/`（新設）`は除外。
fn is_row_heading(line: &str) -> Option<String> {
    let t = line.trim();
    let key = Some(t.to_string());
    if starts_table_heading(t) || starts_with_spaced(t, "附則") || amend_sentence(t) {
        return key;
    }
    // 見出しの無い条（前の条の見出しを共有する「第六条の二　…」）。鍵は条番号。
    if let Some(num) = article_number(t) {
        return Some(num);
    }
    if let Some(rest) = t.strip_prefix('（') {
        if let Some(inner) = rest.strip_suffix('）') {
            // 凡例「（傍線部分は…）」は条見出しではない（注記であり、片側だけの偽行を生む）。新設・削った条の印
            // 「（削る。）」も見出しではない。
            if inner.starts_with("傍線") || leading_mark(t) == Some(t) {
                return None;
            }
            if inner.chars().count() >= 3 && !inner.contains('）') {
                return key;
            }
        }
    }
    None
}

/// 条・別表・附則の書き出しなら鍵（見出しが 1 つでも行を分けてよい、はっきりした区切り）。
fn unit_heading(line: &str) -> Option<String> {
    let t = line.trim();
    if amend_sentence(t) {
        return Some(t.to_string());
    }
    if starts_table_heading(t) || starts_with_spaced(t, "附則") {
        // 鍵は「別表第一号」のような番号まで（改正後・改正前で後に続く文が違う）。
        let key: String = t.chars().take_while(|c| !c.is_whitespace() && !"（〔［".contains(*c)).collect();
        return Some(key);
    }
    article_number(t)
}

/// 行が条の書き出し（`第六条の二　…`。条番号の後に全角空白）なら条番号。列の折り返しで
/// 行頭に来た「第三条の規定により」（空白が無い）は条の書き出しではない。
pub(crate) fn article_number(line: &str) -> Option<String> {
    // 横書きの告示は算用数字で書く（「第285条の３　（略）」）。
    const NUM: &str = "〇一二三四五六七八九十百千0123456789０１２３４５６７８９";
    let t = line.trim();
    let rest = t.strip_prefix('第')?;
    let n = rest.chars().take_while(|c| NUM.contains(*c)).count();
    if n == 0 {
        return None;
    }
    let mut chars: Vec<char> = rest.chars().collect();
    if chars.get(n) != Some(&'条') {
        return None;
    }
    let mut end = n + 1;
    // 枝番号（「の二」「の二の三」）。
    while chars.get(end) == Some(&'の') {
        let m = chars[end + 1..].iter().take_while(|c| NUM.contains(**c)).count();
        if m == 0 {
            break;
        }
        end += 1 + m;
    }
    // 「第十二条及び第十三条　削除」「第九条から第十一条まで　削除」は、まとめて削った条の書き出し（鍵は頭の条）。
    if chars.get(end) != Some(&'\u{3000}') {
        let tail: String = chars[end..].iter().collect();
        let joined = ["及び", "から"].iter().any(|j| {
            tail.strip_prefix(j).and_then(|r| r.split_once('\u{3000}')).is_some_and(|(second, _)| {
                article_number(&format!("{}\u{3000}削除", second.trim_end_matches("まで"))).is_some()
            })
        });
        if !joined {
            return None;
        }
    }
    chars.truncate(end);
    Some(format!("第{}", chars.into_iter().collect::<String>()))
}

/// 号の見出し行か条・別表・附則・告示の区分の書き出しなら鍵（号の番号で分けるときも、条などの書き出しは行の区切りにする。号外第 215 号
/// 75 ページ: 条見出しが 1 つだけのページで、改正前の第八十六条が前の号の行に付き、改正前の欄が 1 条ずつずれていた）。
fn go_or_article_key(line: &str) -> Option<String> {
    // 「別表により算定する…」のような文の続きは別表の書き出しではない（鍵が短い「別表第一」「附則」だけ）。
    unit_heading(line).filter(|k| k.chars().count() <= 10).or_else(|| section_number(line)).or_else(|| go_heading_key(line))
}

/// 告示の区分の書き出し（「第一の四　療担規則…」「第二　」。番号の後に全角空白）なら番号（号外第 215 号 303 ページ:
/// 区分の書き出しが前の区分の号の行に付いていた）。
fn section_number(line: &str) -> Option<String> {
    const NUM: &str = "一二三四五六七八九十";
    let t = line.trim();
    let rest = t.strip_prefix('第')?;
    let chars: Vec<char> = rest.chars().collect();
    let mut end = chars.iter().take_while(|c| NUM.contains(**c)).count();
    if end == 0 {
        return None;
    }
    while chars.get(end) == Some(&'の') {
        let m = chars[end + 1..].iter().take_while(|c| NUM.contains(**c)).count();
        if m == 0 {
            return None;
        }
        end += 1 + m;
    }
    (chars.get(end) == Some(&'\u{3000}')).then(|| format!("第{}", chars[..end].iter().collect::<String>()))
}

/// 号の見出し行（`一　（略）`・`二　次に掲げる…`）なら号番号を鍵として返す。
///
/// 条見出しの無い表（告示の別表の号ごとの改正など）を号単位で揃えるためのフォールバック。
/// 帯の復元で号番号と本文の間の空き（全角空白）が保たれることを前提にし、列折り返しで
/// たまたま漢数字から始まった行（`五重量パーセント以上…`）と区別する。
fn go_heading_key(line: &str) -> Option<String> {
    let t = line.trim();
    let num: String = t.chars().take_while(|c| "一二三四五六七八九十".contains(*c)).collect();
    if num.is_empty() {
        return None;
    }
    t[num.len()..].starts_with('\u{3000}').then_some(num)
}

/// 改め文の 1 文（「別表第一から別表第二十四までを次のように改める。」）か。新旧対照表の後ろに続く改め文で、表の行ではない
/// （号外第 213 号 15 ページ）。行の区切りにして、片側だけの行として表の外へ出す。
fn amend_sentence(t: &str) -> bool {
    t.contains("を次のように") && ["改める。", "加える。", "定める。"].iter().any(|e| t.ends_with(e))
}

/// 別表の書き出し（「別表」「別表第三」「別表第二の二（第十条関係）」）か。番号の後が空白・括弧・行末でない行
/// （前のページの文の続き「別表第三事業のみを営む…」）は別表の書き出しではない（号外第 206 号 274 ページ）。
fn starts_table_heading(t: &str) -> bool {
    if !starts_with_spaced(t, "別表") {
        return false;
    }
    // 「別表」の後の番号（「第三」「二」「１〜別表４」「第一の二」）を飛ばし、その次が空白・括弧・行末なら書き出し。
    let num = |c: char| "〇一二三四五六七八九十百千".contains(c) || c.is_ascii_digit() || ('０'..='９').contains(&c);
    let rest: String = t.trim_start().chars().skip_while(|c| *c != '表').skip(1).collect();
    let mut chars = rest.chars().peekable();
    while chars.peek().is_some_and(|&c| num(c) || "第の号〜・別表".contains(c)) {
        chars.next();
    }
    chars.next().is_none_or(|c| c.is_whitespace() || "（(〔［".contains(c))
}

/// 字間の空白（`附　則`・`別　表` のような均等割り）を無視して `prefix` で始まるか。
pub(crate) fn starts_with_spaced(text: &str, prefix: &str) -> bool {
    let mut chars = text.chars().filter(|c| !c.is_whitespace());
    prefix.chars().all(|p| chars.next() == Some(p))
}

/// 2 列の系列を最長共通部分列で対応付ける。返り値は `(a の index, b の index)` の列で、
/// 片側のみのギャップは `None`。
///
/// 長さの同じ共通部分列がいくつもあるときは、片側だけの要素の直前の反対側の要素の末尾に印（「（削る）」
/// 「（新設）」）があるものを採る（`marked_a[i]`・`marked_b[j]` は要素の末尾に印があるか）。新旧対照表では、
/// 削った条の改正後の欄・新設の条の改正前の欄に印を置くので、印の次の要素が片側だけの行になる（号外第 174 号
/// 7 ページ: 改正後「４　（略）」「（削る）」と改正前の第四十六条の二、改正後の第四十八条の二と改正前「（新設）」。
/// 条見出しの同じ第四十八条の二と第四十六条の二を組むと、第四十七条どうしが組めなかった）。
fn lcs_align(a: &[&str], b: &[&str], marked_a: &[bool], marked_b: &[bool]) -> Vec<(Option<usize>, Option<usize>)> {
    let (n, m) = (a.len(), b.len());
    // 片側だけの要素の直前の反対側の要素に印があるか（a[i] だけの行は b[j - 1]、b[j] だけの行は a[i - 1] を見る）。
    let gap_a = |i: usize, j: usize| u32::from(i < n && j > 0 && marked_b[j - 1]);
    let gap_b = |i: usize, j: usize| u32::from(j < m && i > 0 && marked_a[i - 1]);
    // (共通部分列の長さ, 印に合う片側だけの要素の数)。
    let mut dp = vec![vec![(0u32, 0u32); m + 1]; n + 1];
    for i in (0..=n).rev() {
        for j in (0..=m).rev() {
            if i == n && j == m {
                continue;
            }
            let mut best = (0, 0);
            if i < n && j < m && a[i] == b[j] {
                best = (dp[i + 1][j + 1].0 + 1, dp[i + 1][j + 1].1);
            }
            if i < n {
                best = best.max((dp[i + 1][j].0, dp[i + 1][j].1 + gap_a(i, j)));
            }
            if j < m {
                best = best.max((dp[i][j + 1].0, dp[i][j + 1].1 + gap_b(i, j)));
            }
            dp[i][j] = best;
        }
    }
    let mut res = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && a[i] == b[j] && dp[i][j] == (dp[i + 1][j + 1].0 + 1, dp[i + 1][j + 1].1) {
            res.push((Some(i), Some(j)));
            i += 1;
            j += 1;
        } else if i < n && dp[i][j] == (dp[i + 1][j].0, dp[i + 1][j].1 + gap_a(i, j)) {
            res.push((Some(i), None));
            i += 1;
        } else {
            res.push((None, Some(j)));
            j += 1;
        }
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structures_prose_as_single_paragraph() {
        let doc = Document::from_text("第一条中「甲」を「乙」に改める。");
        assert_eq!(doc.format, "prose");
        assert_eq!(
            doc.blocks,
            vec![Block::Paragraph {
                runs: vec![Run::plain("第一条中「甲」を「乙」に改める。")]
            }]
        );
    }

    #[test]
    fn a_latin_prose_wrap_restores_its_word_space() {
        let text = join_wrapped_lines(&["UNITED KINGDOM OF GREAT BRITAIN", "AND NORTHERN IRELAND"]);
        assert_eq!(text, "UNITED KINGDOM OF GREAT BRITAIN AND NORTHERN IRELAND");
        let text = join_wrapped_lines(&["（５）\u{3000}The place specified by", "President of the University"]);
        assert_eq!(text, "（５）\u{3000}The place specified by President of the University");
    }

    #[test]
    fn unspaced_latin_tokens_and_table_fields_keep_the_original_join() {
        for (a, b) in [
            // URL や和文の中の 1 語には語間の根拠が無い。
            ("当社ホームページhttps://www.example.co.jp/sustainabi", "lity/environment/index.html"),
            ("氏名の英字表記：Hedayatullah", "Hedayat、2025年７月29日に失効"),
            // 頁・行の番号に続く正誤表の欄は、狭い欄で語の途中を区切る。
            ("八三\u{3000}八〜九\u{3000}CAUTION-MAY CONTAIN FLA", "MMABLE VAPOUR"),
            // 一方の行に欧文の語間が無い。
            ("OVC‑HEVs", "chargedepleting Type 1 tests."),
        ] {
            assert_eq!(join_wrapped_lines(&[a, b]), format!("{a}{b}"), "{a}|{b}");
        }
    }

    #[test]
    fn structures_shinkyu_into_after_before() {
        // 見出しが無い小さなセルは単一行になる。
        let text = "前文\n改正後\n甲種\n改正前\n乙類";
        let doc = Document::from_text(text);
        assert_eq!(doc.format, "shinkyu");
        assert_eq!(
            doc.blocks,
            vec![
                Block::Paragraph {
                    runs: vec![Run::plain("前文")]
                },
                Block::Shinkyu {labels:None,
                    rows: vec![ShinkyuRow {
                        after: vec![Run::plain("甲種")],
                        before: vec![Run::plain("乙類")],
                        ..Default::default()
                    }],
                },
            ]
        );
    }

    #[test]
    fn aligns_rows_by_heading_lcs() {
        // 共通見出し（特例A/特例B）は同じ行に、改正後のみの新設（特例C）は片側行に。
        let after = "（特例A）\n第一条新\n（特例B）\n第二条新\n（特例C）\n第三条新";
        let before = "（特例A）\n第一条旧\n（特例B）\n第二条旧";
        let doc = Document::from_text(&format!("改正後\n{after}\n改正前\n{before}"));
        let rows = match &doc.blocks[0] {
            Block::Shinkyu { rows ,..} => rows,
            _ => panic!("shinkyu block"),
        };
        assert_eq!(rows.len(), 3);
        // 行1: 特例A 改正後/改正前 両方。
        assert!(rows[0].after[0].text.contains("第一条新") && rows[0].before[0].text.contains("第一条旧"));
        // 行2: 特例B 両方。
        assert!(rows[1].after[0].text.contains("第二条新") && rows[1].before[0].text.contains("第二条旧"));
        // 行3: 特例C は改正後のみ（新設）。改正前セルは空。
        assert!(rows[2].after[0].text.contains("第三条新"));
        assert!(rows[2].before.is_empty());
    }

    #[test]
    fn aligns_rows_by_go_number_without_article_headings() {
        // 条見出しの無い表は号番号で揃える。列折り返しで漢数字始まりになった行
        // （五重量…）は号ではない。改正前に無い号（三）は片側行になる。
        let after = "一\u{3000}（略）\n二\u{3000}（１）\u{3000}甲酸溶液（濃度が四十\n五重量パーセント）\n三\u{3000}（略）";
        let before = "一\u{3000}（略）\n二\u{3000}（新設）";
        let doc = Document::from_text(&format!("改正後\n{after}\n改正前\n{before}"));
        let rows = match &doc.blocks[0] {
            Block::Shinkyu { rows ,..} => rows,
            _ => panic!("shinkyu block"),
        };
        assert_eq!(rows.len(), 3, "{rows:?}");
        assert!(rows[1].after[0].text.contains("五重量パーセント"));
        assert!(rows[1].before[0].text.contains("（新設）"));
        assert!(rows[2].before.is_empty());
    }

    #[test]
    fn pairs_renumbered_go_rows_by_their_opening() {
        // 号の繰り下げ（改正前の十八・十九が改正後では二十・二十一）。番号が揃わず片側だけの行に
        // なっていたが、番号を除いた書き出しが同じ行を組にする。書き出しが違う行は片側のまま。
        let after = "十七\u{3000}（略）\n二十\u{3000}特定非上場会社の議決権に係る議決権代理行使受任\n\
                     二十一\u{3000}有価証券の引受けのうち元引受契約に係るもの\n二十二\u{3000}新しく加える号の文である";
        let before = "十七\u{3000}（略）\n十八\u{3000}特定非上場会社の議決権に係る議決権代理行使受任\n十九\u{3000}有価証券の引受けのうち元引受契約に係るもの";
        let doc = Document::from_text(&format!("改正後\n{after}\n改正前\n{before}"));
        let Block::Shinkyu { rows ,..} = &doc.blocks[0] else { panic!() };
        let text = |r: &[Run]| r.iter().map(|x| x.text.as_str()).collect::<String>();
        let row = |k: &str| rows.iter().find(|r| text(&r.after).starts_with(k)).unwrap();
        assert!(text(&row("二十\u{3000}").before).starts_with("十八"), "{rows:?}");
        assert!(text(&row("二十一").before).starts_with("十九"), "{rows:?}");
        assert!(row("二十二").before.is_empty(), "{rows:?}");
    }

    #[test]
    fn moves_bunched_new_marks_back_to_the_new_articles() {
        // 新設の条が 3 つ続き、改正前の欄の「（新設）」3 つがまとめて最後の条の行に付いていた。
        let row = |a: &str, b: &str| (a.to_string(), b.to_string());
        let mut rows = vec![
            row("第一条　甲", "第一条　旧甲"),
            row("第一条の二　乙", ""),
            row("第一条の三　丙", ""),
            row("第一条の四　丁", "（新設）\n（新設）\n（新設）"),
        ];
        spread_marks_back(&mut rows);
        assert_eq!(rows[0].1, "第一条　旧甲");
        for r in &rows[1..] {
            assert_eq!(r.1, "（新設）", "{rows:?}");
        }
        // 印以外の字があるセルは動かさない。
        let mut rows = vec![row("第一条の二　乙", ""), row("第一条の三　丙", "第一条の三　旧丙\n（新設）\n（新設）")];
        spread_marks_back(&mut rows);
        assert_eq!(rows[0].1, "");
    }

    #[test]
    fn pairs_same_numbered_articles_with_changed_captions() {
        // 条の見出しが改正で変わり、見出しの鍵がそろわない条も、条番号が同じで文が似ていれば組にする。
        let row = |a: &str, b: &str| (a.to_string(), b.to_string());
        let rows = vec![
            row("（審判手続に係る電子調書の形式的記録事項等）\n第二十五条　審判手続の事務を行う職員は、審判手続の期日ごとに電子調書を作成し、これに次に掲げる事項を記録しなければならない。", ""),
            row("（他の電磁的記録の引用）\n第二十七条　審判手続に係る電子調書には、他の電磁的記録を引用することができる。", ""),
            row("", "（審判手続調書の形式的記載事項）\n第二十五条　審判手続の事務を行う職員は、審判手続の期日ごとに調書を作成しなければならない。調書には、次に掲げる事項を記載しなければならない。"),
            row("", "（調書への引用）\n第二十七条　審判手続の調書には、書面、写真その他審判官が適当と認めるものを引用し、事件記録に添付して調書の一部とすることができる。"),
        ];
        let out = pair_renumbered(rows);
        assert!(out[0].0.contains("第二十五条") && out[0].1.contains("第二十五条"), "{out:?}");
        // 新設の印のある所では条番号で組まない（新設の条が前に入り、元の条が繰り下がったことがある）。
        let rows = vec![
            row("（選定の方法）\n第九条の二　法第二条第十二号の国土交通省令で定める方法は、公募とする。", ""),
            row("", "（新設）"),
            row("", "（選定の方法）\n第九条の二　法第二条第十一号の国土交通省令で定める方法は、公募とする。"),
        ];
        let out = pair_renumbered(rows.clone());
        assert_eq!(out, rows);
    }

    #[test]
    fn realigns_renumbered_items_between_confident_rows() {
        // 号の繰り下げで、番号で組むと別の号が組になる（十七↔十七）。文の似方で組み直す。
        let row = |a: &str, b: &str| (a.to_string(), b.to_string());
        let rows = vec![
            row("十五　特別上場会社等（法第二十六条第一項第三号に掲げるもの）", "十五　特別上場会社等（法第二十六条第一項第三号に掲げるもの）"),
            row("十六　特定非上場会社の議決権に係る議決権代理行使受任", ""),
            row("十七　非上場会社の議決権に係る議決権代理行使受任の後における保有", "十七　有価証券の引受けのうち、次に掲げるもの"),
            row("", "十八　特定非上場会社の議決権に係る議決権代理行使受任"),
            row("", "十九　非上場会社の議決権に係る議決権代理行使受任の後における保有"),
        ];
        let out = realign_weak_windows(rows, false);
        assert!(out.iter().any(|r| r.0.starts_with("十六") && r.1.starts_with("十八")), "{out:?}");
        assert!(out.iter().any(|r| r.0.starts_with("十七") && r.1.starts_with("十九")), "{out:?}");
    }

    #[test]
    fn realigns_added_items_by_units() {
        // 号を加えて繰り下げた表で、改正前の欄の 1 つのセルに号と「〔号を加える。〕」がいくつも入る。号と印に分けて組む。
        let row = |a: &str, b: &str| (a.to_string(), b.to_string());
        let rows = vec![
            row("組織は、次のとおりとする。", "組織は、次のとおりとする。\n〔号を加える。〕"),
            row("一　フィンランドに主たる事務所が所在する団体である　Ａ", "一　ドイツ連邦共和国に主たる事務所が所在する団体である　Ｂ\n〔号を加える。〕"),
            row("二　ドイツ連邦共和国に主たる事務所が所在する団体である　Ｃ", "二　〔同上〕"),
            row("三　アイスランドに主たる事務所が所在する団体である　Ｄ", ""),
            row("四　〔略〕", ""),
        ];
        let out = realign_weak_windows(rows, true);
        assert_eq!(out[0].1, "組織は、次のとおりとする。", "{out:?}");
        assert!(out.iter().any(|r| r.0.starts_with("一") && r.1 == "〔号を加える。〕"), "{out:?}");
        assert!(out.iter().any(|r| r.0.starts_with("二") && r.1.starts_with("一")), "{out:?}");
        assert!(out.iter().any(|r| r.0.starts_with("三") && r.1 == "〔号を加える。〕"), "{out:?}");
        assert!(out.iter().any(|r| r.0.starts_with("四") && r.1.starts_with("二")), "{out:?}");
    }

    #[test]
    fn pairs_replaced_article_and_moves_trailing_mark() {
        let row = |a: &str, b: &str| (a.to_string(), b.to_string());
        let mut rows = vec![
            row("（認定書の交付）\n第二十五条の八の四　認定書を交付する。", ""),
            row("（変更の届出等）\n第二十五条の八の五　届出書を提出する。", "（軽微な変更）\n第二十五条の八の四　軽微な変更は、次に掲げる。\n〔新設〕"),
        ];
        pair_replaced_article(&mut rows);
        assert!(rows[0].1.contains("第二十五条の八の四"), "{rows:?}");
        assert_eq!(rows[1].1, "〔新設〕");
    }

    #[test]
    fn pairs_jointly_deleted_articles() {
        let after = ["（調査事項）", "第五条　調査は、次の事項について行う。", "八　法人番号", "第十二条及び第十三条　削除"];
        let before = ["（調査事項）", "第五条　調査は、次の事項について行う。", "第十二条　前条の入力は、", "第十三条　削除"];
        let rows = align_rows(&after, &before);
        let text = |r: &[Run]| r.iter().map(|x| x.text.as_str()).collect::<String>();
        assert_eq!(rows.len(), 2, "{:?}", rows.iter().map(|r| (text(&r.after), text(&r.before))).collect::<Vec<_>>());
        assert!(text(&rows[1].before).contains("第十三条"));
        assert_eq!(article_number("第九条から第十一条まで　削除"), Some("第九条".to_string()));
    }

    #[test]
    fn pairs_deleted_and_new_articles_by_their_marks() {
        // 号外第 174 号 7 ページ: 第四十六条の二を削り、同じ見出しの第四十八条の二を新設した。見出しの共通部分列は
        // 「調査官…・就労支援室…」と「調査官…・システム計画官…」が同じ長さで、印（（削る）・（新設））に合うのは前者。
        let after = [
            "（調査官）",
            "第四十三条　（略）",
            "４　（略）",
            "（削る）",
            "（就労支援室）",
            "第四十七条　（略）",
            "（システム計画官）",
            "第四十八条の二　労働市場情報システム課に、システム計画官を置く。",
            "（人材確保支援企画官）",
            "第四十八条の三　職業安定局に、人材確保支援企画官を置く。",
        ];
        let before = [
            "（調査官）",
            "第四十三条　（略）",
            "４　（略）",
            "（システム計画官）",
            "第四十六条の二　労働市場センター業務室に、システム計画官を置く。",
            "（就労支援室）",
            "第四十七条　（略）",
            "（新設）",
            "（新設）",
        ];
        let rows = align_rows(&after, &before);
        let text = |r: &[Run]| r.iter().map(|x| x.text.as_str()).collect::<String>();
        let pairs: Vec<(String, String)> = rows.iter().map(|r| (text(&r.after), text(&r.before))).collect();
        assert_eq!(pairs.len(), 5, "{pairs:?}");
        assert_eq!(pairs[1].0, "（削る）");
        assert!(pairs[1].1.contains("第四十六条の二"), "{pairs:?}");
        assert!(pairs[2].0.contains("第四十七条") && pairs[2].1.contains("第四十七条"), "{pairs:?}");
        assert!(pairs[3].0.contains("第四十八条の二") && pairs[3].1 == "（新設）", "{pairs:?}");
        assert!(pairs[4].0.contains("第四十八条の三") && pairs[4].1 == "（新設）", "{pairs:?}");
    }

    #[test]
    fn splits_rows_at_arabic_article_numbers() {
        // 横書きの告示の条番号は算用数字（号外第 215 号 372 ページ）。号を組み替えた条を号の番号で組まず、条で組む。
        assert_eq!(article_number("第285条の３　（略）"), Some("第285条の３".to_string()));
        let after = ["二　（略）", "三　鉛蓄電池を備えるものにあっては、次に掲げる基準", "（電気装置）", "第285条の３　（略）", "一　電気装置にあっては、次に掲げる基準", "イ　高電圧回路の配線", "二　鉛蓄電池を備えるもの"];
        let before = ["二　（略）", "（新設）", "（電気装置）", "第285条の３　（略）", "一　高電圧回路の配線", "二　導電性のバリヤ", "三　原動機用蓄電池の取付け"];
        let rows = align_rows(&after, &before);
        let text = |r: &[Run]| r.iter().map(|x| x.text.as_str()).collect::<String>();
        let pairs: Vec<(String, String)> = rows.iter().map(|r| (text(&r.after), text(&r.before))).collect();
        assert!(pairs.iter().all(|(a, b)| !a.is_empty() && !b.is_empty()), "{pairs:?}");
        assert!(pairs.iter().any(|(a, b)| a.contains("第285条の３") && b.contains("三　原動機用蓄電池")), "{pairs:?}");
    }

    #[test]
    fn shifts_renumbered_items_to_their_better_partner() {
        let row = |a: &str, b: &str| (a.to_string(), b.to_string());
        // 号外第 209 号 55 ページ: 号を加えて七が八に繰り下がった。
        let rows = vec![
            row("七　法第二十六条の四第二項の規定による認定、同条第六項の規定による変更の届出", "七　法第二十七条の三第二項の規定による認定、同条第六項の規定による変更の届出"),
            row("八　法第二十七条の三第二項の規定による認定、同条第六項の規定による変更の届出", ""),
            row("九　（略）", "八　（略）"),
        ];
        let out = shift_to_better_partner(rows);
        assert_eq!(out[0].1, "", "{out:?}");
        assert!(out[1].1.starts_with("七　法第二十七条の三"), "{out:?}");
        // 号外第 215 号 72 ページ: 印だけの号も繰り下げに合わせて組む。
        let rows = vec![
            row("四　新しい号の文で、ほかの号とは違う書き出しのもの", "四　加入者の氏名、住所、個人番号若しくは区別"),
            row("五　加入者の氏名、住所、個人番号若しくは区別", "五　〔同上〕\n２　〔同上〕"),
            row("六　〔略〕\n２　〔略〕", ""),
        ];
        let out = shift_to_better_partner(rows);
        assert_eq!(out[0].1, "", "{out:?}");
        assert!(out[1].1.starts_with("四　加入者"), "{out:?}");
        assert_eq!(out[2].1, "五　〔同上〕\n２　〔同上〕", "{out:?}");
    }

    #[test]
    fn shifts_items_toward_a_dangling_new_mark() {
        // 号外第 215 号 223 ページ: 号を 1 つ削り 1 つ加えて、改正前の欄が 1 つずつずれる一覧。
        let row = |a: &str, b: &str| (a.to_string(), b.to_string());
        let rows = vec![
            row("三　コロナウイルスＲＮＡワクチン（令和七年八月二十八日に承認）を一回筋肉内に注射する", ""),
            row("四　コロナウイルスＲＮＡワクチン（令和八年五月十八日に承認）を一回筋肉内に注射する", "四　コロナウイルスＲＮＡワクチン（令和六年十月三日に承認）を一回筋肉内に注射する"),
            row("五　コロナウイルスＲＮＡワクチン（令和八年五月十八日に承認）を充填済シリンジにより注射する", "五　コロナウイルスＲＮＡワクチン（令和七年八月二十八日に承認）を一回筋肉内に注射する"),
            row("附　則\nこの省令は、令和八年十月一日から施行する。", "（新設）"),
        ];
        let out = shift_to_better_partner(rows);
        assert!(out[0].1.starts_with("四"), "{out:?}");
        assert!(out[1].1.starts_with("五"), "{out:?}");
        assert_eq!(out[2].1, "（新設）", "{out:?}");
        assert_eq!(out[3].1, "", "{out:?}");
    }

    #[test]
    fn pairs_cells_ending_with_the_same_omission_label() {
        // 号外第 192 号 15 ページ: 改正後「…［・　略］」の向かいは、次の行の改正前「…［・　同左］」。
        let row = |a: &str, b: &str| (a.to_string(), b.to_string());
        let rows = vec![
            row("ウ．少額短期保険\n［略］\n［削る。］\n［・　略］", ""),
            row("（記載上の注意）\n［略］\n別紙様式第25号の３", "（記載上の注意）\n１．推奨保険商品の状況を記載すること。\n［・　同左］"),
            row("", "（記載上の注意）\n［同左］\n別紙様式第25号の３"),
        ];
        let out = shift_to_better_partner(rows);
        assert!(out[0].1.ends_with("［・　同左］"), "{out:?}");
        assert!(out[1].1.contains("別紙様式"), "{out:?}");
        assert_eq!(out.len(), 2, "{out:?}");
    }

    #[test]
    fn moves_chapter_heading_with_its_marks_and_renumbered_omissions() {
        // 号外第 172 号 72 ページ: 改正前「（新設）」「第二条の二　（略）」「第四章の二の二　医療計画」「（新設）」×3。
        let after = [
            "（地域医療構想の事項）",
            "第二条の二　法第七条の二第三項の厚生労働省令で定める事項は、構想区域の病床の数とする。",
            "第二条の三　（略）",
            "第四章の二の二　地域医療構想及び医療計画",
            "（基準）",
            "第三十条の二十七の三　法第三十条の三の三の基準は、次のとおりとする。",
            "（将来の病床数の必要量の算定）",
            "第三十条の二十七の四　将来の病床数の必要量は、別表第六により算定する。",
            "（事項）",
            "第三十条の二十七の五　法の厚生労働省令で定める事項は、次のとおりとする。",
        ];
        let before = ["（新設）", "第二条の二　（略）", "第四章の二の二　医療計画", "（新設）", "（新設）", "（新設）"];
        let rows = align_rows(&after, &before);
        let text = |r: &[Run]| r.iter().map(|x| x.text.as_str()).collect::<String>();
        let pairs: Vec<(String, String)> = rows.iter().map(|r| (text(&r.after), text(&r.before))).collect();
        assert!(pairs.iter().all(|(a, b)| !a.is_empty() && !b.is_empty()), "{pairs:?}");
        assert!(pairs.iter().any(|(a, b)| a.starts_with("第二条の三") && b.starts_with("第二条の二")), "{pairs:?}");
        assert!(pairs.iter().any(|(a, b)| a.starts_with("第四章の二の二") && b.starts_with("第四章の二の二")), "{pairs:?}");
    }

    #[test]
    fn recognizes_table_headings_but_not_sentences_starting_with_table() {
        assert!(starts_table_heading("別表第三"));
        assert!(starts_table_heading("別表二（第三条関係）"));
        assert!(starts_table_heading("別表１〜別表４　（略）"));
        assert!(starts_table_heading("別　表"));
        // 前のページの文の続き（号外第 206 号 274 ページ）。
        assert!(!starts_table_heading("別表第三事業のみを営む他の会社を除く。）から委託を受けて"));
        assert!(!starts_table_heading("別表第一）の上欄に掲げる物の種類に応じて"));
        assert!(amend_sentence("別表第一から別表第二十四までを次のように改める。"));
    }

    #[test]
    fn pairs_each_new_article_with_one_of_the_marks() {
        // 号外第 187 号 18 ページ: 改正前の欄は「（新設）」2 つだけ。
        let after = ["第十四条　第二条の二第一項の規定は、測定について準用する。", "２　前項の測定は、別表第二による。", "（リスクアセスメント対象物の濃度の測定）", "第十五条　測定は、次に定めるところによる。", "一　試料空気の採取"];
        let before = ["（新設）", "（新設）"];
        let rows = align_rows(&after, &before);
        let text = |r: &[Run]| r.iter().map(|x| x.text.as_str()).collect::<String>();
        let pairs: Vec<(String, String)> = rows.iter().map(|r| (text(&r.after), text(&r.before))).collect();
        assert_eq!(pairs.len(), 2, "{pairs:?}");
        assert!(pairs[0].0.starts_with("第十四条") && pairs[0].1 == "（新設）", "{pairs:?}");
        assert!(pairs[1].0.starts_with("（リスクアセスメント") && pairs[1].1 == "（新設）", "{pairs:?}");
    }

    #[test]
    fn moves_body_before_an_added_article_mark_up_one_row() {
        // 号外第 176 号 29 ページ: 改正後の第五条は改正前の第六条、「〔条を加える。〕」は新設の第六条の向かい。
        let row = |a: &str, b: &str| (a.to_string(), b.to_string());
        let rows = vec![
            row("（保険企画室等）\n第五条　総務課に、保険企画室及び調査室並びに保険企画専門官一人を置く。", ""),
            row("（信用機構企画室等）\n第六条　信用課に、信用機構企画室を置く。", "（信用機構企画室等）\n第六条　総務課に、信用機構企画室、保険企画室及び調査室並びに企画官一人を置く。\n〔条を加える。〕"),
        ];
        let out = shift_to_better_partner(rows);
        assert!(out[0].1.contains("第六条　総務課に"), "{out:?}");
        assert_eq!(out[1].1, "〔条を加える。〕", "{out:?}");
    }

    #[test]
    fn moves_trailing_chapter_heading_and_mark_to_their_rows() {
        // 号外第 196 号 1 ページ: 改正前「第八条…」「（新設）」「第二章…」。
        let after = ["（南極史跡記念物）", "第八条　史跡は、別表第四に掲げるものとする。", "（対応措置）", "第八条の二　対応措置は、合理的な措置とする。", "第二章　南極地域活動計画の確認", "第九条　（略）"];
        let before = ["（南極史跡記念物）", "第八条　史跡は、別表第四に掲げるものとする。", "（新設）", "第二章　南極地域活動計画の確認", "第九条　（略）"];
        let rows = align_rows(&after, &before);
        let text = |r: &[Run]| r.iter().map(|x| x.text.as_str()).collect::<String>();
        let pairs: Vec<(String, String)> = rows.iter().map(|r| (text(&r.after), text(&r.before))).collect();
        assert!(pairs.iter().any(|(a, b)| a.contains("第八条の二") && b == "（新設）"), "{pairs:?}");
        assert!(pairs.iter().any(|(a, b)| a.starts_with("第二章") && b.starts_with("第二章")), "{pairs:?}");
    }

    #[test]
    fn moves_leading_marks_to_the_previous_row() {
        let row = |a: &str, b: &str| (a.to_string(), b.to_string());
        let mut rows = vec![row("第十一条の二　新しい条", ""), row("第十二条　甲", "（新設）\n第十二条　旧甲")];
        move_leading_marks_back(&mut rows);
        assert_eq!(rows[0].1, "（新設）");
        assert_eq!(rows[1].1, "第十二条　旧甲");
        assert_eq!(leading_mark("（削る。）"), Some("（削る。）"));
    }

    #[test]
    fn merges_items_of_a_new_paragraph() {
        let row = |a: &str, b: &str| (a.to_string(), b.to_string());
        let rows = vec![
            row("一　被保険者等記号・番号", "（新設）"),
            row("二　計算期間の始期及び終期", ""),
            row("三　申請者の氏名", ""),
            row("（見出し）\n第十条　…", "（見出し）\n第十条　…"),
        ];
        let out = merge_new_item_runs(rows);
        assert_eq!(out.len(), 2, "{out:?}");
        assert!(out[0].0.contains("三　申請者の氏名"));
        assert_eq!(item_number("十二　…"), Some(12));
        assert_eq!(item_number("二十　…"), Some(20));
        assert_eq!(item_number("一般"), None);
    }

    #[test]
    fn shifts_omitted_row_past_new_items() {
        // 号を 4 つ加えて「三十七」以降を繰り下げた。改正前の「三十七　（略）」は改正後の「四十一　（略）」の行。
        let row = |a: &str, b: &str| (a.to_string(), b.to_string());
        let mut rows = vec![
            row("三十二〜三十六　（略）", "三十二〜三十六　（略）\n（新設）\n（新設）\n（新設）\n（新設）"),
            row("三十七　ペルフルオロアルカン酸", "三十七　（略）"),
            row("三十八　長鎖ペルフルオロアルカン酸関連物質", ""),
            row("三十九　チオりん酸", ""),
            row("四十　ポリ塩化直鎖パラフィン", ""),
            row("四十一　（略）\n附　則", ""),
        ];
        shift_omitted_past_new(&mut rows);
        assert_eq!(rows[0].1, "三十二〜三十六　（略）");
        for r in &rows[1..5] {
            assert_eq!(r.1, "（新設）", "{rows:?}");
        }
        assert_eq!(rows[5].1, "三十七　（略）");
    }

    #[test]
    fn recognizes_add_and_delete_marks() {
        // 新しい書き方の印（「〔号を加える。〕」「〔項を削る。〕」）も新設・削った条の印。
        assert_eq!(leading_mark("〔号を加える。〕"), Some("〔号を加える。〕"));
        assert_eq!(leading_mark("〔項を削る。〕〔項を削る。〕"), Some("〔項を削る。〕"));
        assert_eq!(leading_mark("（新設）"), Some("（新設）"));
        assert_eq!(leading_mark("〔同上〕"), None);
        assert_eq!(leading_mark("〔第三条の規定により読み替えて適用する場合を含む。〕"), None);
        assert_eq!(only_marks("〔号を削る。〕\n〔号を削る。〕"), vec!["〔号を削る。〕", "〔号を削る。〕"]);
        // 縦組みの角括弧（U+FE47・U+FE48）は「［号を加える。］」と読むので、同じ印。
        assert_eq!(leading_mark("［号を加える。］"), Some("［号を加える。］"));
        assert_eq!(leading_mark("［項を削る。］［項を削る。］"), Some("［項を削る。］"));
        assert_eq!(leading_mark("［同上］"), None);
    }

    #[test]
    fn merges_table_continued_on_next_page() {
        // 1 ページ目の最後の条（第三条）が 2 ページ目へ続き、2 ページ目で次の条が始まる。
        let text = "改正後\n（甲の規定）\n第一条　甲\n（乙の規定）\n第三条　乙の前半\n改正前\n（甲の規定）\n第一条　旧甲\n（乙の規定）\n第三条　旧乙の前半\n\
                    改正後\nの後半。\n（丙の規定）\n第四条　丙\n（丁の規定）\n第五条　丁\n改正前\nの後半。\n（丙の規定）\n第四条　旧丙\n（丁の規定）\n第五条　旧丁";
        let doc = Document::from_text(text);
        assert_eq!(doc.blocks.len(), 1, "{:?}", doc.blocks);
        let Block::Shinkyu { rows ,..} = &doc.blocks[0] else { panic!() };
        assert_eq!(rows.len(), 4, "{rows:?}");
        assert!(rows[1].after[0].text.contains("乙の前半の後半。"), "{rows:?}");
        assert!(rows[1].before[0].text.contains("旧乙の前半の後半。"), "{rows:?}");
        assert!(rows[2].after[0].text.contains("第四条"));
    }

    #[test]
    fn pairs_rows_whose_heading_changed() {
        // 見出しの文言が変わった条（改正後「（乙の手続）」・改正前「（乙の申請）」）は 1 行にまとめる。
        let after = "（甲の規定）\n第一条　甲\n（乙の手続）\n第二条　新";
        let before = "（甲の規定）\n第一条　甲\n（乙の申請）\n第二条　旧";
        let doc = Document::from_text(&format!("改正後\n{after}\n改正前\n{before}"));
        let Block::Shinkyu { rows ,..} = &doc.blocks[0] else { panic!() };
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows[1].after[0].text.contains("新") && rows[1].before[0].text.contains("旧"));
    }

    #[test]
    fn splits_rows_at_article_without_caption() {
        // 前の条の見出しを共有する「第六条の二」は別の行。見出しの直後の「第六条」は見出しと同じ行。
        let after = "（免許を要しない無線局）\n第六条　〔略〕\n第六条の二　法第四条第三号の総務省令で定める機能は、次のとおり。";
        let before = "（免許を要しない無線局）\n第六条　〔同上〕\n第六条の二　〔同上〕";
        let doc = Document::from_text(&format!("改正後\n{after}\n改正前\n{before}"));
        let Block::Shinkyu { rows ,..} = &doc.blocks[0] else { panic!() };
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows[0].after[0].text.starts_with("（免許を要しない無線局）\n第六条"));
        assert!(rows[1].after[0].text.starts_with("第六条の二") && rows[1].before[0].text.starts_with("第六条の二"));
    }

    #[test]
    fn moves_new_article_mark_to_its_row() {
        // 「附　則」の後の「（新設）」は、改正後だけにある（新設の）条の行のもの。
        let after = "附　則\n（経過措置）\n第二条　新しい条";
        let before = "附　則\n（新設）";
        let doc = Document::from_text(&format!("改正後\n{after}\n改正前\n{before}"));
        let Block::Shinkyu { rows ,..} = &doc.blocks[0] else { panic!() };
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0].before[0].text.trim(), "附　則");
        assert_eq!(rows[1].before[0].text.trim(), "（新設）");
    }

    #[test]
    fn splits_rows_at_article_after_changed_caption() {
        // 見出しの文言が変わった条（改正後と改正前で見出しが違う）が続いても、条ごとの行に分ける。
        let after = "（甲室）\n第一条　甲\n（削る）\n（乙室）\n第二条　乙";
        let before = "（甲室及び丙室）\n第一条　甲\n２　丙\n（乙室及び丁室）\n第二条　乙";
        let doc = Document::from_text(&format!("改正後\n{after}\n改正前\n{before}"));
        let Block::Shinkyu { rows ,..} = &doc.blocks[0] else { panic!() };
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows[1].after[0].text.starts_with("（乙室）") && rows[1].before[0].text.starts_with("（乙室及び丁室）"));
    }

    #[test]
    fn one_paren_caption() {
        assert!(is_one_paren("（令附則第四条（経過措置）の申出）"));
        assert!(!is_one_paren("（甲室）第一条　甲（乙室）"));
    }

    #[test]
    fn article_number_needs_space_after_number() {
        assert_eq!(article_number("第六条の二　法第四条").as_deref(), Some("第六条の二"));
        assert_eq!(article_number("第六十五条の十四　令第八十七条"), Some("第六十五条の十四".to_string()));
        // 列の折り返しで行頭に来た参照は条の書き出しではない。
        assert_eq!(article_number("第三条の規定により"), None);
    }

    #[test]
    fn handles_multiple_shinkyu_segments() {
        // 多ページ表: 改正後/改正前 が複数段。2 段目の先頭が条の見出しで始まらなければ、
        // 1 段目の最後の行の続きとしてつなぐ（ページの切れ目は列の折り返しと同じ）。
        let text = "改正後\nA1\n改正前\nB1\n改正後\nA2\n改正前\nB2";
        let doc = Document::from_text(text);
        assert_eq!(
            doc.blocks,
            vec![Block::Shinkyu {labels:None,
                rows: vec![ShinkyuRow {
                    after: vec![Run::plain("A1A2")],
                    before: vec![Run::plain("B1B2")],
                    ..Default::default()
                }]
            }]
        );
    }

    #[test]
    fn to_text_roundtrips_markers() {
        let text = "前文\n改正後\n甲種\n改正前\n乙類";
        let doc = Document::from_text(text);
        assert_eq!(doc.to_text(), text);
    }

    #[test]
    fn joins_column_wrapped_lines_keeping_structure() {
        // 列折り返し（語の途中改行）は結合し、号・条・文末の改行は残す。
        let lines = vec![
            "第六十二条かつお・まぐろ漁業者は、次に掲げる行為をしな",
            "ければならない。",
            "一（略）",
            "二当該さめを所持すること。",
        ];
        let runs = cell_runs(&lines);
        let text = &runs[0].text;
        // 「しな」+「ければ」は連結される。
        assert!(text.contains("行為をしなければならない。"), "{text}");
        // 号「一」「二」は改行で分かれる。
        let after_first = text.split('\n').collect::<Vec<_>>();
        assert!(after_first.iter().any(|l| l.trim() == "一（略）"), "{text}");
        assert!(after_first.iter().any(|l| l.starts_with("二当該さめ")), "{text}");
    }

    #[test]
    fn a_parenthesized_number_glyph_starts_a_subdivision() {
        // 添付一覧 No.8: 号の細分（ⅰ）を 1 字「⒤」で組み、前の行の「次に掲げる事項」に追い込んでいた。
        let lines = ["（２）通信による教育を行う場合次に掲げる事項", "⒤その一年の対面により行う授業の授業時間数が百二十時間以上であること。", "（ii）その修業期間を通ずる単位数"];
        assert_eq!(join_wrapped_lines(&lines).split('\n').collect::<Vec<_>>(), lines);
        assert!(join_wrapped_lines(&["次に掲げるもの", "⑴甲"]).contains('\n'));
        // 列末まで組んだ行の参照から折り返した番号（2026-10-09 号外223号 3 ページ）は続き。
        let text = join_wrapped_lines(&["別表第二の三第二号の二（４０）（vii）中「部分品」の下に「並びにその他のガスタービン」を加え、同号（４０）", "⒳中「及び換気用」を「、換気用」に改め、「フード」の下に「及び密閉形の生物学的安全キャビネッ"]);
        assert!(!text.contains('\n'), "{text}");
    }

    #[test]
    fn a_label_wrapped_inside_an_open_parenthesis_continues_the_sentence() {
        // 2026-07-31 号外173号 71 ページ: the column ends at 「（④ハ」 and the reference goes on with 「（ロ）」.
        let lines = [
            "④イの各項に定める発着エリア内のインターチェンジから④ロ（イ）に定める周遊エリア内のイ",
            "ンターチェンジまで、④ハ（イ）に定めるインターチェンジのうちいずれかを経由して往復（④ハ",
            "（ロ）に定めるインターチェンジ間を乗り継ぐ場合を含む）し、④ロ（イ）に定める周遊エリア内を通",
            "行するＥＴＣ車",
        ];
        assert!(!join_wrapped_lines(&lines).contains('\n'));
        // A closed parenthesis, or a short column, before the label still starts the item.
        assert!(join_wrapped_lines(&["金融商品取引業に含めることとする。（第二条第八項関係）", "（ロ）暗号資産取引業を行う金融商品取引業者に対し"]).contains('\n'));
        assert!(join_wrapped_lines(&["次に掲げる者（④ハ", "（ロ）暗号資産取引業を行う金融商品取引業者に対し、金融商品取引業及び金融商品取引法"]).contains('\n'));
    }

    #[test]
    fn joins_numbers_wrapped_mid_word() {
        // 実ページ（g00164 0041 改正前・h01754 0002・g00160 0049）の列。数の途中で列が折り返している。
        let text = join_wrapped_lines(&[
            "する金額と租税特別措置法（昭和三十二年法律第二",
            "十六号）第四十一条の十六の二第一項第一号イに掲げ",
            "る場合（令和九年以後の各年分にあつては、同項に掲",
            "げる場合）における同項の規定による基礎控除の額の",
        ]);
        assert!(text.contains("法律第二十六号）第四十一条"), "{text}");
        let text = join_wrapped_lines(&["額に相当する金額と租税特別措置法（昭和", "三十二年法律第二十六号）第四十一条の十", "六の二第一項第一号イに掲げる場合（令和", "九年以後の各年分にあつては、同項に掲げ"]);
        assert!(!text.contains('\n'), "{text}");
        let text = join_wrapped_lines(&["「二二四、七〇〇」に、「三六九、一〇〇」を「四一四、四〇〇」に、「五五二、四〇〇」を「六〇五、", "四〇〇」に、「七一一、五〇〇」を「八六一、六〇〇」に改める。"]);
        assert!(text.contains("「六〇五、四〇〇」"), "{text}");
        // 号・項を指す語（「第七号並びに…」）は条の見出しではない。
        let text = join_wrapped_lines(&["の科目（以下この号、次号、第五号及び", "第七号並びに第四項及び第七項において", "「実習科目」という。）を除く。）を修めて"]);
        assert!(text.contains("第五号及び第七号並びに"), "{text}");
        // 折り返した括弧書き（g00160 0058）。1 行で閉じる見出しや番号の括弧は改行のまま。
        let text = join_wrapped_lines(&[
            "は、当該事項につき同項各号に掲げる場合の区分に応じ、当該各号に定める方法により投資主",
            "（その期間内に当該方法による提供計算書類等の提供の請求をした者を除く。）に対して提供し",
            "たものとみなす。",
            "（経過措置）",
            "第二条　この府令の施行の際現に存する投資法人については、なお従前の例による。ただし",
            "（１）　前号に掲げるもの",
        ]);
        assert!(text.contains("投資主（その期間内に"), "{text}");
        assert!(text.contains("\n（経過措置）\n"), "{text}");
        assert!(text.contains("\n（１）　前号"), "{text}");
    }

    #[test]
    fn keeps_items_and_lists_that_start_with_numbers() {
        // 号の番号（空白で区切る）は改行のまま。
        let text = join_wrapped_lines(&["四　法第四条第三号の総務省令で定める無線局は、次に掲げるものとする", "一　次に掲げる条件に適合するもの"]);
        assert_eq!(text.lines().count(), 2, "{text}");
        // 散文の段落で号の番号の後ろの空白が落ちたもの（「三日本郵政」）は、数の続きとみなさない。
        let text = join_wrapped_lines(&["二　日本銀行に関する制度の企画及び立案に関すること", "三日本郵政株式会社"]);
        assert_eq!(text.lines().count(), 2, "{text}");
        // 1 列に 1 つずつ並べた地番（短い列）は、位取りの数でもつなげない（h01798 0006）。
        let text = join_wrapped_lines(&["岐阜県岐阜市大字岩井", "字矢之洞三八〇番二〇〇", "字嶽四四二番七から四四二番九まで", "四四三番二", "四四五番二"]);
        assert!(text.ends_with("まで\n四四三番二\n四四五番二"), "{text}");
        // 名簿の行（h01789 0008）。
        let text = join_wrapped_lines(&["三六三四林田俊一八、七、三一", "三八五九早川正八、四、三〇", "四〇五四小川裕通八、七、三一"]);
        assert_eq!(text.lines().count(), 3, "{text}");
    }

    #[test]
    fn separates_omission_marks() {
        // 省略の印は 1 列を占める（g00164 0041 改正後）。
        let text = join_wrapped_lines(&["第六条　〔略〕", "〔２・３　略〕", "４　法第四条第三号の総務省令で定める無線局は、次に掲げるものとする。"]);
        assert_eq!(text, "第六条　〔略〕\n〔２・３　略〕\n４　法第四条第三号の総務省令で定める無線局は、次に掲げるものとする。");
        let text = join_wrapped_lines(&["五MHz以下の周波数の電波を使用するもの", "〔三〜十一　同上〕"]);
        assert_eq!(text.lines().count(), 2, "{text}");
        // 印の後ろの列も続けない（備考は別の行）。
        let text = join_wrapped_lines(&["〔六〜十四　略〕", "備考　表中の〔　〕の記載は注記である。"]);
        assert_eq!(text.lines().count(), 2, "{text}");
        // 文の途中の括弧（「〔　〕の記載」）や、後ろに本文の続く印は行を分けない。
        assert!(!is_bracket_note("〔　〕の記載及び対象規定の二重傍線"));
        assert!(!is_bracket_note("〔項を加える。〕年限二年以上のものに限る。"));
        assert!(is_bracket_note("〔略〕〔２・３　略〕"));
        assert!(is_bracket_note("［様式　別紙二十三　挿入］"));
    }

    #[test]
    fn serializes_to_json() {
        let doc = Document::from_text("改正後\n甲\n改正前\n乙");
        let json = serde_json::to_string(&doc).unwrap();
        assert!(json.contains("\"format\":\"shinkyu\""));
        assert!(json.contains("\"kind\":\"shinkyu\""));
        // underline は false のとき省略される。
        assert!(!json.contains("underline"));
    }
}


#[cfg(test)]
#[path="model_native_heading_tests.rs"]
mod native_heading_tests;

#[cfg(test)]#[path="model_parallel_item_tests.rs"]mod parallel_item_tests;
