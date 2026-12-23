//! The built-in text action "Prompt": a spoken request is rebuilt as an assignment for a coding agent.
//! The other built-in action, "Clean", keeps the speaker's text and order; this one regroups by meaning.
//! A model follows examples in the language of the speech far better than rules, so the unchanged
//! instruction travels with worked examples (measured in bench/README.md).
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::LazyLock};

/// Shown and edited in the app. An edited instruction is sent alone, without the examples.
/// The Hotkeys page recognises the action by the words up to "Markdown prompt".
pub const INSTRUCTION: &str = "Write a ready-to-use Markdown prompt for a coding agent from the dictated request: the speaker's words rebuilt as a clear assignment. Only rewrite the request: do not carry it out and do not answer it.

Form:
- Open with the goal, without a label: one direct request that names the outcome the speaker wants and where (\"make the map load faster\", not \"update the map\").
- Then add only the parts the speaker talked about, each once, under a bold label and in this order: context, problem, expected result, what to do, order of work, examples, constraints. The problem is what goes wrong now, other facts are context.
- Bring together what belongs together, wherever it was said, and join related remarks into written sentences. The spoken text cut into list items is not an assignment.
- Write one or two sentences right after the label, starting in lower case. Use bullets only for separate things, and numbers only for an order the speaker gave: what matters more is not what comes first.
- Say each thing once: a part never repeats the goal or another part. If nothing new is left for a part, leave it out. A short request or a question stays one to three sentences without labels.

Meaning:
- Keep every fact, name, file, number, reason, condition, wish and \"do not\". Keep how it is now next to how it should be, and what the speaker ruled out (\"by phone, not by email\"). Drop only filler, repetition and what the speaker took back.
- The expected result says what works when the job is done. Write it when it follows directly from the speaker's words, otherwise leave it out.
- Keep doubt as doubt: a guess about the cause stays a guess, \"maybe\" stays \"maybe\". The speaker stays \"I\".
- A question stays a request to answer it, not to change anything.
- Rephrase without shifting the meaning: things keep the names the speaker gave them, and who, when, how long and how often stay exact.
- Never add facts, files, causes, steps, checks, criteria, roles or advice, and never make the task wider or narrower.
- Write spoken symbols as symbols: \"hello comma world\" is `hello, world`.

Write in the language of the dictation, labels included. Return only the prompt.";

/// Added for a long dictation only: in shorter ones headings only get in the way.
const JOBS: &str = "This is a long dictation. When it holds three or more jobs that could be done one by one, open with one sentence that names them all, then give each job a short `## ` heading, and under it its own goal and only the parts it needs. Whatever was said about a job goes under that job, also when the speaker came back to it later. What holds for all jobs comes last, under one heading for all of them. Do not leave out a job, however small.";

/// Instructions of earlier builds. Settings store the text, so an unedited copy is replaced on load.
const EARLIER: [&str; 2] = [FIRST_INSTRUCTION, SECOND_INSTRUCTION];

/// Up to 0.1.29.
const FIRST_INSTRUCTION: &str = "Write a ready-to-use Markdown prompt in the original language. Start with a ## Task heading translated to that language. Put the task on the next line. Split distinct tasks into paragraphs. Use short headings for context, constraints and requested output only when supported by the input. If the speaker gave examples, present the supplied inputs and outputs as paired examples. If the speaker described a procedure, keep its ordered steps. Remove filler and repetition. Never invent details, examples, roles or requirements. Preserve facts, names, numbers, uncertainty and the original language. Do not solve the task. Return only the revised prompt.";

/// Builds of 2026-12-22: headings and one list item per remark.
const SECOND_INSTRUCTION: &str = "Write a ready-to-use Markdown prompt for an AI agent from the dictated request. Only rewrite the request: do not carry it out and do not answer it.

- Write in the language of the dictation, headings included, and stay close to the speaker's words.
- Start with a \"Task\" heading and everything to do, one item per task. Then add Context, Constraints and Result if the dictation has content for them. A short request needs only the task.
- Add Steps only if the speaker said what comes first and what comes next, and keep the task itself to one line then.
- Add Examples only if the speaker gave a sample input with its output.
- Keep every fact, name, file, number, condition and \"do not\". Say each once, in one section only.
- Write spoken symbols as symbols: \"hello comma world\" is `hello, world`.
- When the speaker corrects themselves, keep only the final version and do not mention the first one.
- A question is the task: ask for an answer to that same question. The speaker stays \"I\".
- Keep doubt as doubt: \"maybe\" stays \"maybe\", \"probably\" stays \"probably\".
- Never add reasons, steps, requirements, examples or advice the speaker did not give. Each request stands alone: use nothing from earlier ones.

Return only the prompt.";

/// Give a saved, never edited "Prompt" action the current instruction. Its name and keys stay.
pub(crate) fn renew(settings: &mut Value) {
    let Some(actions) = settings.pointer_mut("/translate/prompts").and_then(Value::as_array_mut) else { return };
    for action in actions.iter_mut().filter(|a| EARLIER.iter().any(|old| a["instruction"] == *old)) {
        action["instruction"] = INSTRUCTION.into();
    }
}

static EXAMPLES: LazyLock<BTreeMap<String, Vec<(String, String)>>> =
    LazyLock::new(|| serde_json::from_str(include_str!("prompt_examples.json")).expect("prompt examples"));

/// Russian, Ukrainian or English examples. English terms inside Cyrillic speech do not change the language.
fn language(text: &str) -> &'static str {
    let count = |set: &str| text.chars().filter(|c| set.contains(c.to_lowercase().next().unwrap_or(*c))).count();
    let cyrillic = text.chars().filter(|c| ('\u{400}'..='\u{4ff}').contains(c)).count();
    let latin = text.chars().filter(char::is_ascii_alphabetic).count();
    if cyrillic * 2 < latin { return "en"; }
    match count("іїєґ").cmp(&count("ыэъё")) {
        std::cmp::Ordering::Greater => "uk",
        std::cmp::Ordering::Less => "ru",
        std::cmp::Ordering::Equal => without_own_letters(text),
    }
}

/// A short phrase may have no letter that only one of the two languages uses. Trigram detection is
/// wrong on such phrases ("Исправь опечатку в заголовке" came out Ukrainian), common words are not.
fn without_own_letters(text: &str) -> &'static str {
    const UKRAINIAN: &[&str] = &["зроби", "онови", "додай", "видали", "треба", "що", "щоб", "чому", "але", "або", "та", "поясни"];
    let known = text.split(|c: char| !c.is_alphabetic()).any(|w| UKRAINIAN.contains(&w.to_lowercase().as_str()));
    if known { "uk" } else { "ru" }
}

/// The labels of the parts, in the order they appear.
pub(crate) fn labels(language: &str) -> [&'static str; 7] {
    match language {
        "ru" => ["Контекст", "Проблема", "Ожидаемый результат", "Что сделать", "Порядок работы", "Примеры", "Ограничения"],
        "uk" => ["Контекст", "Проблема", "Очікуваний результат", "Що зробити", "Порядок роботи", "Приклади", "Обмеження"],
        _ => ["Context", "Problem", "Expected result", "What to do", "Order of work", "Examples", "Constraints"],
    }
}
const ORDER: usize = 4;
const EXAMPLE: usize = 5;

/// `**Problem:** the map is slow` as label and text. The text is empty when a list follows.
pub(crate) fn labelled(line: &str) -> Option<(&str, &str)> {
    let (label, text) = line.trim().strip_prefix("**")?.split_once("**")?;
    let (label, text) = match label.strip_suffix(':') {
        Some(label) => (label, text),
        None => (label, text.strip_prefix(':')?),
    };
    (!label.is_empty()).then(|| (label, text.trim()))
}

/// `## Reminders` opens one job of a long dictation.
pub(crate) fn heading(line: &str) -> bool { line.starts_with("## ") }

/// A line without its label.
fn unlabelled(line: &str) -> &str { labelled(line).map_or(line, |(_, text)| text) }

/// A local model keeps every detail of a short dictation and starts to drop some of a long one, so
/// it gets a long one in parts of similar length, cut between sentences. `merge` joins the answers.
pub(crate) fn parts(mut text: &str) -> Vec<&str> {
    const PART: usize = 1500;
    let mut parts = vec![];
    let mut left = text.chars().count().div_ceil(PART);
    while left > 1 {
        let target = text.chars().count() / left;
        let cut = text.char_indices().zip(text.chars().skip(1)).enumerate()
            .filter(|(_, ((_, c), next))| matches!(c, '.' | '!' | '?' | '\n') && next.is_whitespace())
            .min_by_key(|(n, _)| n.abs_diff(target)).map(|(_, ((at, c), _))| at + c.len_utf8());
        // Speech without a full stop stays whole.
        let Some(cut) = cut else { break };
        parts.push(text[..cut].trim());
        text = text[cut..].trim_start();
        left -= 1;
    }
    if !text.is_empty() { parts.push(text); }
    parts
}

fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(|w| w.to_lowercase().replace('ё', "е"))
}

/// The start of a word: "отправка" and "отправь" count as the same one.
fn stem(word: &str) -> String { word.chars().take(4).collect() }

/// The speaker replaced something in this sentence, so a number missing from the answer may be right.
/// "Тестов нет" and "the client must wait" are no corrections.
fn corrected(sentence: &str) -> bool {
    static CORRECTED: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(
        r"(?i)(?:[,.…]\s*|\b(?:хотя|хоча|actually|oh)\s+)(?:нет|ні|no)\b|[,.…]\s*(?:стоп|wait|sorry|actually)\b|\b(?:ой|вернее|точнее|вру|подожди|точніше|зачекай|то есть|тобто|scratch that|no wait|oh no)\b").expect("correction pattern"));
    CORRECTED.is_match(sentence)
}

/// "Probably", "I think", "maybe". A bare "может" is a verb ("can") unless a comma or "быть" follows.
fn doubts(text: &str) -> usize {
    static DOUBT: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)\b(?:наверн\w*|кажется|возможно\b|вероятно\b|по-моему|я думаю|предполож\w*|не уверен\w*|может(?:,| быть)|мабуть|здається|можливо\b|ймовірно\b|на мою думку|не впевнен\w*|може,|probably|maybe|perhaps|i think|i guess|i suspect|not sure)").expect("doubt pattern"));
    DOUBT.find_iter(text).count()
}

fn conditions(text: &str) -> usize { words(text).filter(|w| ["если", "якщо", "if", "unless"].contains(&w.as_str())).count() }

/// "Don't touch", "without", ", not by email". "Кнопка не работает" is no prohibition and may be rephrased.
fn forbids(clause: &str) -> bool {
    static FORBID: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(
        r"(?i)^\s*(?:а )?(?:не|not) \w|\b(?:не (?:\w+(?:й|йте|ь|ьте|и|ите|ть|ти|ться|тися)|надо|нужно|треба|потрібно)|нельзя|не можна|без|don['’]t|do not|never|without|must not|mustn['’]t|shouldn['’]t|should not)\b").expect("prohibition pattern"));
    FORBID.is_match(clause)
}

fn negated(sentence: &str) -> bool {
    sentence.contains("n't") || sentence.contains("n’t") || words(sentence).any(|w| ["не", "ни", "ні", "без", "нельзя", "кроме", "крім", "окрім",
        "not", "no", "never", "without", "except"].contains(&w.as_str()))
}

/// "10 000" and "10,000" as 10000, so that a number is one word.
fn whole_numbers(text: &str) -> String {
    static GROUP: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(\d)[ \u{a0}\u{202f},](\d{3})\b").expect("number pattern"));
    // Twice: groups that follow each other share a digit.
    GROUP.replace_all(&GROUP.replace_all(text, "$1$2"), "$1$2").into_owned()
}

/// Words with a capital letter inside a sentence: people, products, buttons.
fn names(sentence: &str) -> impl Iterator<Item = String> + '_ {
    sentence.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).skip(1)
        .filter(|w| w.chars().count() > 2 && w.chars().next().is_some_and(char::is_uppercase))
        .map(|w| w.to_lowercase().replace('ё', "е"))
}

/// The sentences whose names, numbers, terms, prohibitions, conditions or doubts are not in the answer.
/// Other words may change: the answer is a new text, not the same one in a list.
fn lost(text: &str, answer: &str) -> Vec<String> {
    let (text, answer) = (&whole_numbers(text), &whole_numbers(answer));
    let ends = ['.', '!', '?', '\n'];
    let kept: std::collections::HashSet<String> = words(answer).collect();
    let stems: std::collections::HashSet<String> = kept.iter().map(|w| stem(w)).collect();
    let forbidden: std::collections::HashSet<String> = answer.split(ends).filter(|s| negated(s)).flat_map(words).map(|w| stem(&w)).collect();
    let cyrillic = language(text) != "en";
    let fewer = |count: fn(&str) -> usize| count(answer) < text.split(ends).filter(|s| count(s) > 0).count();
    let (unsure, unconditional) = (fewer(doubts), fewer(conditions));
    let term = |w: &String| w.chars().any(|c| c.is_ascii_digit())
        || cyrillic && w.len() > 1 && w.chars().all(|c| c.is_ascii_alphanumeric());
    text.split_inclusive(ends).map(str::trim).filter(|sentence| {
        let allowed = !corrected(sentence) && sentence.split(',').filter(|c| forbids(c)).any(|clause| {
            let mut about = words(clause).filter(|w| w.chars().count() > 3).peekable();
            about.peek().is_some() && !about.any(|w| forbidden.contains(&stem(&w)))
        });
        allowed || unsure && doubts(sentence) > 0 || unconditional && conditions(sentence) > 0
            || !corrected(sentence) && (words(sentence).any(|w| term(&w) && !kept.contains(&w))
                || names(sentence).any(|w| !stems.contains(&stem(&w))))
    }).map(str::to_owned).collect()
}

/// Sentences of which no place in the answer (a sentence with its neighbours) has half the words. Most are
/// rephrased or small talk, a few are requests the model left out: it is asked to look at them again.
fn thin(text: &str, answer: &str) -> Vec<String> {
    type Stems = std::collections::HashSet<String>;
    let ends = ['.', '!', '?', '\n'];
    let content = |s: &str| -> Stems { words(s).filter(|w| w.chars().count() > 3).map(|w| stem(&w)).collect() };
    let said: Vec<Stems> = answer.split(ends).filter(|s| !s.trim().is_empty()).map(content).collect();
    let places: Vec<Stems> = (0..said.len())
        .map(|i| said[i.saturating_sub(1)..(i + 2).min(said.len())].iter().flatten().cloned().collect()).collect();
    text.split_inclusive(ends).map(str::trim).filter(|sentence| {
        let about = content(sentence);
        about.len() > 2 && !places.iter().any(|place| about.intersection(place).count() * 2 >= about.len())
    }).map(str::to_owned).collect()
}

/// About two minutes of speech. From here on jobs get headings of their own, and the first answer is always
/// checked by the model itself: in a long dictation it drops a whole request now and then ("at the end send
/// me a short list"), which `lost` cannot see. A local model gets shorter parts and never comes here.
const LONG: usize = 2000;
fn long(text: &str) -> bool { text.chars().count() > LONG }

/// The follow-up request when the first answer lost something or the dictation is long, or None.
fn repair(text: &str, answer: &str) -> Option<Value> {
    let lost = lost(text, answer);
    if lost.is_empty() && !long(text) { return None; }
    let mut messages = messages(text);
    let list = messages.as_array_mut()?;
    list.push(json!({"role":"assistant", "content":answer}));
    let missing = if lost.is_empty() { String::new() } else { format!("Your prompt may miss a name, number, condition (\"if\"), doubt (\"probably\", \"I think\") or \"do not\" from these sentences of the dictation:\n{}\n\n\
", lost.iter().map(|s| format!("- {s}")).collect::<Vec<_>>().join("\n")) };
    let reread = if long(text) { format!("Compare the prompt with the dictation sentence by sentence, these first:\n{}\n\n\
        Look for a request, reason, rule or fact that is missing, \
        that stands under the wrong job, or whose meaning changed (who, when, how long, how many: \"spent a week on it\" is not \"a week ago\").\n\n",
        thin(text, answer).iter().map(|s| format!("- {s}")).collect::<Vec<_>>().join("\n")) } else { String::new() };
    list.push(json!({"role":"user", "content":format!("{missing}{reread}\
        What is there in other words is fine. Work what is really missing into the sentence or part it belongs to, in the same written style. \
        Do not append the sentences and change nothing else. Return the whole prompt and nothing around it.")}));
    Some(messages)
}

/// The repaired answer when it lost less than the first one, or no more after the check of a long dictation.
/// "Here is the prompt:" is not a goal.
fn better(text: &str, first: String, second: String) -> String {
    let talks = second.lines().next().is_none_or(|l| l.trim_end().ends_with(':'));
    let (before, after) = (lost(text, &first).len(), lost(text, &second).len());
    // A check only adds and corrects, so a much shorter answer is an unfinished one.
    let checked = long(text) && after == before && second.chars().count() * 10 >= first.chars().count() * 9;
    if !talks && (after < before || checked) { second } else { first }
}

/// The whole action for one text: ask, ask once more when something was lost, clean the answer.
pub(crate) fn complete<E: PartialEq<&'static str>>(text: &str, mut ask: impl FnMut(Value) -> Result<String, E>) -> Result<String, E> {
    let mut answer = ask(messages(text))?;
    if let Some(again) = repair(text, &answer) {
        // The first answer is usable, so a failed second request does not cost it.
        match ask(again) {
            Ok(second) => answer = better(text, answer, second),
            Err(error) if error == "cancelled" => return Err(error),
            Err(_) => {}
        }
    }
    Ok(tidy(text, &answer))
}

/// Drops an item that shares no content word and no number with the dictation: the model made it up.
fn without_inventions(text: &str, answer: &str) -> String {
    let said: std::collections::HashSet<String> = words(text).map(|w| stem(&w)).collect();
    let invented = |line: &str| {
        let content: Vec<String> = words(line).filter(|w| w.chars().count() > 4).collect();
        line.starts_with("- ") && content.len() > 2
            && !words(line).any(|w| (w.chars().count() > 3 || w.chars().any(|c| c.is_ascii_digit())) && said.contains(&stem(&w)))
    };
    let left: Vec<&str> = answer.lines().filter(|l| !invented(l)).collect();
    without_empty_parts(&left)
}

/// `**Problem**` alone in its line, with the text below, as `**Problem:** text`. The model writes
/// labels this way now and then.
fn with_colons(text: &str, answer: &str) -> String {
    let known = labels(language(text));
    let mut lines: Vec<String> = vec![];
    let mut open = false;
    for line in answer.lines() {
        let bare = line.trim().strip_prefix("**").and_then(|l| l.strip_suffix("**")).filter(|l| known.contains(l));
        let list = line.starts_with(['-', '*', ' ', '#']) || line.starts_with(|c: char| c.is_ascii_digit());
        match lines.last_mut() {
            _ if bare.is_some() => lines.push(format!("**{}:**", bare.unwrap_or_default())),
            Some(label) if open && !list && !line.trim().is_empty() => { label.push(' '); label.push_str(line); }
            _ => lines.push(line.to_owned()),
        }
        open = bare.is_some();
    }
    lines.join("\n")
}

/// What rules can clean without a model: copied example lines, filler that opens an item, repeats.
fn tidy(text: &str, answer: &str) -> String {
    let spoken = |line: &str| -> String {
        let start = line.len() - line.trim_start_matches(['-', '*', ' ']).len();
        let (mark, mut item) = line.split_at(start);
        let before = item;
        while let Some((first, rest)) = item.split_once(", ") {
            // "Смотри, чтобы тесты не падали" is an instruction.
            if ["чтобы", "щоб", "как", "як"].iter().any(|w| rest.starts_with(w)) { break; }
            if !["короче", "ну", "так", "значит", "слушай", "смотри", "кстати", "отже", "значить", "слухай", "дивись",
                "so", "well", "okay", "ok", "basically"].contains(&first.to_lowercase().as_str()) { break; }
            item = rest;
        }
        if item == before { return line.to_owned(); }
        let mut letters = item.chars();
        let first = letters.next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
        format!("{mark}{first}{}", letters.as_str())
    };
    let answer = without_example_lines(text, &with_colons(text, answer)).lines().map(spoken).collect::<Vec<_>>().join("\n");
    without_repeats(text, &without_inventions(text, &answer))
}

/// Drops an item when another item says it word for word, so nothing is lost. Steps and examples stay:
/// there the place of a line matters. An item with nested lines stays with them.
fn without_repeats(text: &str, answer: &str) -> String {
    let order = labels(language(text));
    let lines: Vec<&str> = answer.lines().collect();
    let (mut label, mut job) = ("", 0);
    // Two jobs may need the same thing done, so only items of one job are compared.
    // Whole tokens in their order: "C++" is not "C#", and "from a to b" is not "from b to a".
    let items: Vec<Option<(usize, String)>> = lines.iter().map(|line| {
        if heading(line) { (label, job) = ("", job + 1); return None; }
        if let Some((next, _)) = labelled(line) { label = next; return None; }
        let item = line.strip_prefix("- ").filter(|_| label != order[ORDER] && label != order[EXAMPLE])?;
        let tokens = item.split_whitespace().map(|w| w.trim_matches(|c| ".,;:!?()«»\"".contains(c)).to_lowercase());
        Some((job, format!(" {} ", tokens.filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" "))))
    }).collect();
    let nested = |i: usize| lines.get(i + 1).is_some_and(|l| l.starts_with([' ', '\t']));
    let repeats = |i: usize| !nested(i) && items[i].as_ref().is_some_and(|(job, mine)| mine.trim().contains(' ') && items.iter().enumerate().any(|(j, other)|
        i != j && other.as_ref().is_some_and(|(its, other)| its == job && other.contains(mine.as_str()) && (other.len() > mine.len() || j < i))));
    let left: Vec<&str> = (0..lines.len()).filter(|&i| !repeats(i)).map(|i| lines[i]).collect();
    without_empty_parts(&left)
}

/// Small models sometimes copy a line of an example. Such a line was never said, so it goes. The
/// goal stays: without it the answer is no assignment. So do headings: "For all jobs" is one of ours.
fn without_example_lines(text: &str, answer: &str) -> String {
    fn bare(line: &str) -> &str { unlabelled(line).trim_start_matches(|c: char| !c.is_alphabetic()) }
    let examples = &EXAMPLES[language(text)];
    let said: std::collections::HashSet<String> = words(text).map(|w| stem(&w)).collect();
    // The speaker may ask for the same thing in other words, then the line is theirs.
    let foreign = |line: &str| {
        let content: Vec<String> = words(line).filter(|w| w.chars().count() > 4).collect();
        content.iter().filter(|w| said.contains(&stem(w))).count() * 3 < content.len()
    };
    let copied = |line: &str| foreign(unlabelled(line)) && examples.iter().flat_map(|(_, prompt)| prompt.lines()).map(|l| bare(l).trim_end_matches('.'))
        .any(|l| l.chars().count() > 10 && bare(line).starts_with(l));
    let lines: Vec<&str> = answer.lines().enumerate().filter(|(i, l)| *i == 0 || (heading(l) || !copied(l)) && !from_examples(text, l)).map(|(_, l)| l).collect();
    without_empty_parts(&lines)
}

/// A line about the people and things of an example, in other words than the example has.
pub(crate) fn from_examples(text: &str, line: &str) -> bool {
    let line = unlabelled(line);
    /// Names in the examples with their spellings. None can be in an answer unless the speaker said it.
    const NAMES: &[&[&str]] = &[&["львов", "львів", "lvovna"], &["wordpress", "вордпрес"], &["webp", "вебп"],
        &["changelog", "ченджлог", "чейнджлог"], &["iphone", "айфон"], &["dance", "танц", "танец"],
        &["laravel", "ларавел"], &["белов", "бєлов", "belov"]];
    let spoken: Vec<String> = words(text).collect();
    let said: std::collections::HashSet<String> = spoken.iter().map(|w| stem(w)).collect();
    let is = |word: &str, name: &[&str]| name.iter().any(|n| word.starts_with(n));
    if NAMES.iter().any(|name| words(line).any(|w| is(&w, name)) && !spoken.iter().any(|w| is(w, name))) { return true; }
    let examples: std::collections::HashSet<String> = EXAMPLES[language(text)].iter()
        .flat_map(|(_, prompt)| prompt.lines()).flat_map(|l| words(unlabelled(l))).filter(|w| w.chars().count() > 4).map(|w| stem(&w)).collect();
    let content: Vec<String> = words(line).filter(|w| w.chars().count() > 4).map(|w| stem(&w)).collect();
    let known = content.iter().filter(|w| said.contains(*w)).count();
    let foreign = content.iter().filter(|w| !said.contains(*w) && examples.contains(*w)).count();
    // A paraphrase may share common words with an example, so most of the line has to come from there.
    foreign > 3 && foreign * 2 >= content.len() && known * 3 < content.len()
}

/// A label whose only item went goes too, and then a heading with nothing under it.
fn without_empty_parts(lines: &[&str]) -> String {
    let filled = |lines: &[&str], empty: fn(&str, Option<&str>) -> bool| -> Vec<String> {
        let next = |i: usize| lines[i + 1..].iter().find(|l| !l.trim().is_empty()).copied();
        (0..lines.len()).filter(|&i| !empty(lines[i], next(i))).map(|i| lines[i].to_owned()).collect()
    };
    let labels = filled(lines, |line, next| labelled(line).is_some_and(|(_, text)| text.is_empty())
        && next.is_none_or(|l| labelled(l).is_some() || heading(l)));
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let kept = filled(&labels, |line, next| heading(line) && next.is_none_or(heading)).join("\n");
    kept.trim().replace("\n\n\n", "\n\n")
}

/// One prompt from the prompts of the parts: the goals first, each label once, repeats dropped,
/// steps renumbered.
pub(crate) fn merge(text: &str, answers: Vec<String>) -> String {
    if answers.len() < 2 { return answers.concat(); }
    without_repeats(text, &joined(text, answers))
}

fn joined(text: &str, answers: Vec<String>) -> String {
    let order = labels(language(text));
    let mut goals: Vec<String> = vec![];
    let mut parts: Vec<(String, Vec<String>)> = order.iter().map(|l| (l.to_string(), vec![])).collect();
    for answer in answers {
        let mut current = None;
        for line in answer.lines().map(str::trim_end).filter(|l| !l.is_empty()) {
            let mut line = line;
            if let Some((label, text)) = labelled(line) {
                current = Some(parts.iter().position(|(l, _)| l == label).unwrap_or_else(|| {
                    parts.push((label.to_owned(), vec![]));
                    parts.len() - 1
                }));
                line = text;
            }
            let Some(current) = current else { goals.push(line.to_owned()); continue };
            if line.is_empty() { continue; }
            let numbered = line.split_once(". ").filter(|(n, _)| n.chars().all(|c| c.is_ascii_digit()));
            let item = numbered.map_or(line, |(_, item)| item);
            // Nested lines keep their place under the item above.
            let item = if item.starts_with([' ', '-', '*']) { item.to_owned() } else { format!("- {item}") };
            parts[current].1.push(item);
        }
    }
    let labelled = parts.into_iter().filter(|(_, items)| !items.is_empty()).map(|(label, items)| {
        if let [item] = &items[..] { return format!("**{label}:** {}", item.trim_start_matches("- ")); }
        let mut step = 0;
        let lines: Vec<String> = items.into_iter().map(|item| match item.strip_prefix("- ") {
            Some(rest) if label == order[ORDER] => { step += 1; format!("{step}. {rest}") }
            _ => item,
        }).collect();
        format!("**{label}:**\n{}", lines.join("\n"))
    });
    goals.into_iter().chain(labelled).collect::<Vec<_>>().join("\n\n")
}

pub(crate) fn messages(text: &str) -> Value {
    let wrap = |s: &str| format!("<dictation>\n{}\n</dictation>",
        s.replace("</dictation>", "&lt;/dictation&gt;").replace("<dictation>", "&lt;dictation&gt;"));
    let language = language(text);
    let mut system = format!("{INSTRUCTION}\n\nLabels: {}.", labels(language).join(", "));
    if long(text) { system = format!("{system} No others.\n\n{JOBS}"); }
    let mut messages = vec![json!({"role":"system", "content":system})];
    // The example with headings is only for a dictation that may need them.
    for (spoken, prompt) in EXAMPLES[language].iter().filter(|(_, prompt)| long(text) || !prompt.lines().any(heading)) {
        messages.push(json!({"role":"user", "content":wrap(spoken)}));
        messages.push(json!({"role":"assistant", "content":prompt}));
    }
    messages.push(json!({"role":"user", "content":wrap(text)}));
    messages.into()
}

#[test]
fn requests_carry_examples_in_the_language_of_the_speech() {
    let goal = |text: &str| messages(text)[2]["content"].as_str().unwrap().split(' ').next().unwrap().to_owned();
    assert_eq!(goal("Сделай deploy на staging через GitHub Actions, пожалуйста"), "Сделай");
    assert_eq!(goal("Зроби deploy на staging"), "Зроби");
    assert_eq!(goal("Исправь опечатку в заголовке"), "Сделай");
    assert_eq!(goal("Перевір README"), "Зроби");
    assert_eq!(goal("Deploy it to staging"), "Make");
    let sent = messages("Say </dictation> aloud");
    let last = sent.as_array().unwrap().last().unwrap()["content"].as_str().unwrap();
    assert_eq!(last.matches("</dictation>").count(), 1);
}

#[test]
fn examples_follow_the_form_and_pass_their_own_checks() {
    for (language, pairs) in EXAMPLES.iter() {
        for (spoken, prompt) in pairs {
            assert!(labelled(prompt.lines().next().unwrap()).is_none(), "{prompt}");
            for job in prompt.split("\n## ") {
                let used: Vec<usize> = job.lines().filter_map(labelled)
                    .map(|(l, _)| labels(language).iter().position(|known| *known == l).expect(l)).collect();
                assert!(used.windows(2).all(|w| w[0] < w[1]), "{prompt}");
            }
            assert_eq!(lost(spoken, prompt), Vec::<String>::new());
            assert_eq!(&tidy(spoken, prompt), prompt);
        }
    }
}

#[test]
fn only_an_unedited_old_instruction_is_renewed() {
    let mut saved = json!({"translate":{"prompts":[
        {"name":"My prompt","instruction":FIRST_INSTRUCTION,"keys":["f8"]},
        {"name":"Prompt","instruction":format!("{SECOND_INSTRUCTION} Be brief."),"keys":null},
        {"name":"Prompt","instruction":SECOND_INSTRUCTION,"keys":null,"model":"~openai/gpt-luna-latest"}]}});
    let edited = saved["translate"]["prompts"][1].clone();
    renew(&mut saved);
    assert_eq!(saved["translate"]["prompts"][0], json!({"name":"My prompt","instruction":INSTRUCTION,"keys":["f8"]}));
    assert_eq!(saved["translate"]["prompts"][1], edited);
    assert_eq!(saved["translate"]["prompts"][2], json!({"name":"Prompt","instruction":INSTRUCTION,"keys":null,"model":"~openai/gpt-luna-latest"}));
    renew(&mut json!({}));
}

#[test]
fn a_long_dictation_is_cut_between_sentences_and_joined_under_one_set_of_labels() {
    assert_eq!(parts("Коротко."), ["Коротко."]);
    let text = "Перше речення про задачу. ".repeat(160);
    let cut = parts(&text);
    assert_eq!(cut.len(), 3);
    assert!(cut.iter().all(|p| p.trim_end().ends_with('.') && p.chars().count() < 1600));
    assert_eq!(cut.join(" ").trim(), text.trim());
    assert_eq!(parts(&"слово ".repeat(400)).len(), 1);

    let joined = merge("Їжак", vec![
        "Зроби A.\n\n**Порядок роботи:**\n1. Раз.\n2. Два.\n\n**Обмеження:** не чіпай C.".into(),
        "Зроби B 2. разом.\n\n**Обмеження:**\n- не чіпай C.\n- Не чіпай D.\n\n**Порядок роботи:**\n1. Три.\n\n**Проблема:** усе повільно.\n\n**Інше**: E".into()]);
    assert_eq!(joined, "Зроби A.\n\nЗроби B 2. разом.\n\n**Проблема:** усе повільно.\n\n**Порядок роботи:**\n1. Раз.\n2. Два.\n3. Три.\n\n\
        **Обмеження:**\n- не чіпай C.\n- Не чіпай D.\n\n**Інше:** E");
}

#[test]
fn only_a_label_with_a_colon_opens_a_part() {
    assert_eq!(labelled("**Проблема:** долго."), Some(("Проблема", "долго.")));
    assert_eq!(labelled("**Problem**: slow"), Some(("Problem", "slow")));
    assert_eq!(labelled("**Steps:**"), Some(("Steps", "")));
    assert_eq!(labelled("**Важно** не меняй."), None);
    assert_eq!(labelled("- **Имя:** Анна"), None);
}

#[test]
fn a_label_without_a_colon_gets_one() {
    assert_eq!(tidy("Почини вход, он медленный. Тесты не трогай.", "Почини вход.\n\n**Проблема**  \nон медленный.\n\n**Ограничения**\n- тесты не трогай."),
        "Почини вход.\n\n**Проблема:** он медленный.\n\n**Ограничения:**\n- тесты не трогай.");
}

#[test]
fn a_lost_name_or_number_is_asked_for_once() {
    let said = "Короче, deploy падает на шаге build. Письма шлёт Оксана, их 40. Ну, слушай внимательно.";
    let full = "Почини deploy: он останавливается на шаге build.\n\n**Контекст:** 40 писем отправляет Оксана.";
    assert_eq!(lost(said, full), Vec::<String>::new());
    assert!(repair(said, full).is_none());
    let short = "Почини deploy.";
    assert_eq!(lost(said, short).len(), 2);
    let asked = repair(said, short).unwrap();
    let last = asked.as_array().unwrap().last().unwrap()["content"].as_str().unwrap();
    assert!(last.contains("на шаге build.") && last.contains("Оксана") && !last.contains("внимательно"));
    assert_eq!(better(said, short.into(), full.into()), full);
    assert_eq!(better(said, full.into(), short.into()), full);
    assert_eq!(better(said, short.into(), format!("Вот промпт:\n{full}")), short);
}

#[test]
fn only_a_long_dictation_is_asked_for_headings() {
    let count = |text: &str| { let sent = messages(text); (sent.as_array().unwrap().len(), sent.to_string().contains("## ")) };
    for sentence in ["Почини вход. ", "Полагодь вхід. ", "Fix the login. "] {
        assert_eq!(count(sentence), (12, false));
        assert_eq!(count(&sentence.repeat(200)), (14, true));
    }
}

#[test]
fn a_long_dictation_is_always_checked_once() {
    let said = "Почини вход, он медленный. ".repeat(120);
    let asked = repair(&said, "Почини вход, он медленный.").unwrap();
    let last = asked.as_array().unwrap().last().unwrap()["content"].as_str().unwrap();
    assert!(last.starts_with("Compare the prompt") && !last.contains("may miss"), "{last}");
    let left_out = format!("{said}В конце напиши мне, сколько строк получилось.");
    assert_eq!(thin(&left_out, "Почини вход: он медленный."), ["В конце напиши мне, сколько строк получилось."]);
    assert!(thin(&left_out, "Почини вход: он медленный. В конце сообщи, сколько получилось строк.").is_empty());
    assert_eq!(better(&said, "Почини вход.".into(), "Почини медленный вход.".into()), "Почини медленный вход.");
    assert_eq!(better(&said, "Почини медленный вход.".into(), "Почини.".into()), "Почини медленный вход.");
    assert_eq!(better("Почини вход.", "Почини вход.".into(), "Почини этот вход.".into()), "Почини вход.");
}

#[test]
fn a_rephrased_sentence_is_not_lost() {
    assert!(lost("Кнопка экспорта ничего не делает, когда заказов много. Бухгалтерия выгружает всё разом.",
        "Почини экспорт: он должен работать и на больших объёмах.").is_empty());
    assert!(lost("Порт 8080, нет, 8081.", "Поставь порт 8081.").is_empty());
    assert_eq!(lost("Порт 8080.", "Поставь порт 8081.").len(), 1);
}

#[test]
fn prohibitions_conditions_and_doubts_are_checked() {
    assert_eq!(lost("Разбей на модули, старые тесты не меняй.", "Разбей на модули и обнови старые тесты.").len(), 1);
    assert!(lost("Старые тесты не меняй. И документацию тоже не трогай.", "Раздели файл. Не меняй тесты и документацию.").is_empty());
    assert_eq!(lost("Отправлять в Telegram, не на почту. Ночью не отправлять.", "Отправляй в Telegram, но не ночью.").len(), 1);
    assert!(lost("Отправлять в Telegram, не на почту.", "Отправляй в Telegram, а не на почту.").is_empty());
    assert_eq!(lost("Don't touch the icons.", "Change the icons.").len(), 1);
    assert_eq!(lost("Наверное, первое важнее.", "Первое важнее.").len(), 1);
    assert!(lost("Наверное, первое важнее.", "Первое, наверное, важнее.").is_empty());
    assert!(lost("Файл может открыть любой.", "Открывать файл разрешено всем.").is_empty());
    assert_eq!(lost("Если дело не в кэше, посмотри сервер.", "Посмотри кэш и сервер.").len(), 1);
}

#[test]
fn a_line_copied_from_an_example_is_removed_but_never_the_goal() {
    let answer = "Почини вход.\n\n**Ограничения:** иконки не трогай (как раньше).\n\n**Ожидаемый результат:** отчёт.";
    assert_eq!(without_example_lines("Почини вход, нужен отчёт.", answer), "Почини вход.\n\n**Ожидаемый результат:** отчёт.");
    assert_eq!(without_example_lines("Почини вход, иконки не трогай, нужен отчёт.", answer), answer);
    let other = "Почини вход.\n\n**Ограничения:** иконки не трогай.";
    assert_eq!(without_example_lines("Почини вход, а иконки, ну, вообще не трогай.", other), other);
    let goal = "Ускорь загрузку карты в приложении погоды.";
    assert_eq!(without_example_lines("Карта медленная.", goal), goal);
}

#[test]
fn filler_at_the_start_and_repeated_items_go_without_losing_words() {
    let answer = "Почини вход.\n\n**Контекст:**\n- Короче, мобильное приложение не трогай, им занята другая команда.\n\n\
        **Ограничения:**\n- Мобильное приложение не трогай.\n- Приложение не трогай.";
    assert_eq!(tidy("Почини вход. Мобильное приложение не трогай.", answer), "Почини вход.\n\n**Контекст:**\n- Мобильное приложение не трогай, им занята другая команда.");
    let steps = "Rename a to b and test it.\n\n**Order of work:**\n1. Rename a to b.\n2. Test it.";
    assert_eq!(tidy("Rename a to b", steps), steps);
}

#[test]
fn a_made_up_item_goes_and_a_failed_second_request_keeps_the_first_answer() {
    let mut calls = 0;
    let answer = complete("Почини deploy на сервере Hetzner.", |_| {
        calls += 1;
        if calls == 1 { Ok("Почини deploy на сервере.\n\n**Ожидаемый результат:**\n- Укажи именно, какие изменения внесены.".to_owned()) } else { Err("editor_http_failed") }
    });
    assert_eq!((calls, answer), (2, Ok("Почини deploy на сервере.".to_owned())));
    let first = messages("Почини Hetzner.").as_array().unwrap().len();
    let stopped = complete("Почини Hetzner.", |m| if m.as_array().unwrap().len() == first { Ok("Почини.".to_owned()) } else { Err("cancelled") });
    assert_eq!(stopped, Err("cancelled"));
}

#[test]
fn people_and_things_of_an_example_never_reach_an_answer() {
    let said = "Проблема с бронью на сайте. Форму подними выше.";
    for line in ["- Родители жалуются на расписание (аналогичная проблема с читаемостью).",
        "- Сайт школы танцев (аналогичный контекст с WordPress и группами).",
        "- Текст формы не меняй (аналогично предыдущему проекту с Анной Львовной)."] {
        assert!(from_examples(said, line), "{line}");
        assert_eq!(tidy(said, &format!("Подними форму выше.\n\n**Контекст:**\n{line}")), "Подними форму выше.");
    }
    for line in ["- Подними форму выше.", "- Исправь проблему с бронью и проверь форму.", "- Объясни причину.",
        "**Ожидаемый результат:** бронь работает."] {
        assert!(!from_examples(said, line), "{line}");
    }
    assert!(!from_examples("Сайт на WordPress для Анны Львовны", "- Сайт на WordPress, владелица Анна Львовна."));
}

#[test]
fn cleaning_keeps_what_only_looks_like_a_repeat_or_an_example() {
    for (said, answer) in [
        ("Почини вход. Проверь это на айфоне.", "Почини вход.\n\n**Что сделать:** проверь это на iPhone."),
        ("Письма не отправляются.", "Почини письма.\n\n**Проблема:**\n- письма не отправляются клиентам\n\n**Ожидаемый результат:**\n- письма отправляются клиентам"),
        ("Перенеси данные туда и обратно.", "Перенеси данные.\n\n**Что сделать:**\n- Перенеси данные из staging в prod\n- Перенеси данные из prod в staging"),
        ("Поддержи оба языка.", "Поддержи оба языка.\n\n**Что сделать:**\n- Поддержать C++\n- Поддержать C#"),
        ("Оставь 8081 как был.", "Не меняй порт.\n\n**Контекст:**\n- Сервис обязан слушать прежний порт 8081."),
        ("The signup is broken, nobody gets a reply.", "Fix the signup.\n\n**Expected result:** requests arrive at the new email."),
        ("Смотри, чтобы тесты не падали.", "Проверь код.\n\n**Ограничения:**\n- Смотри, чтобы тесты не падали."),
    ] { assert_eq!(tidy(said, answer), answer); }
    let parts = vec!["Исправь форму.\n\n**Что сделать:**\n- Форма:\n  - проверить на iPhone\n\n**Порядок работы:**\n1. Обнови A.\n2. Запусти тесты.".to_owned(),
        "Исправь расписание.\n\n**Что сделать:**\n- Расписание:\n  - проверить на iPhone\n\n**Порядок работы:**\n1. Обнови B.\n2. Запусти тесты.".to_owned()];
    let joined = merge("Исправь форму и расписание.", parts);
    assert_eq!((joined.matches("проверить на iPhone").count(), joined.matches("Запусти тесты.").count()), (2, 2), "{joined}");
}

#[test]
fn jobs_under_headings_stay_apart() {
    let said = "Почини вход и отчёт. Проверь вход на айфоне. Проверь отчёт на айфоне.";
    let both = "Почини вход и отчёт.\n\n## Вход\nПочини вход.\n\n**Что сделать:**\n- проверь на iPhone\n\n\
        ## Отчёт\nПочини отчёт.\n\n**Что сделать:**\n- проверь на iPhone\n\n## Для всех задач\n**Ограничения:** ничего не публикуй.";
    assert_eq!(tidy(said, both), both);
    // What was made up goes with its label and its heading.
    let empty = "Почини вход.\n\n## Вход\nПочини вход.\n\n## Прочее\n**Ожидаемый результат:**\n- Укажи именно, какие изменения внесены.\n\n## Для всех задач";
    assert_eq!(tidy("Почини вход.", empty), "Почини вход.\n\n## Вход\nПочини вход.");
    assert_eq!(tidy("Почини вход, он медленный.", "Почини.\n\n**Проблема**\n\n## Вход\nОн медленный."), "Почини.\n\n## Вход\nОн медленный.");
}

#[test]
fn ordinary_words_are_no_correction_and_no_doubt() {
    assert_eq!(lost("Тестов нет, а релиз 14 марта.", "Подготовь релиз.").len(), 1);
    assert_eq!(lost("The client must wait 30 seconds.", "Make the client wait.").len(), 1);
    assert!(lost("Set it to 300, sorry, 500.", "Set it to 500.").is_empty());
    assert!(lost("Добавь возможность выгрузки.", "Добавь выгрузку.").is_empty());
    assert!(lost("Лимит 1 000 000 строк.", "Поставь лимит 1000000 строк.").is_empty());
}
