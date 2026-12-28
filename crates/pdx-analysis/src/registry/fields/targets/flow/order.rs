//! Arrange the selected operations in execution order. The flat program
//! keeps both traversal and execution independent of the Rust call stack.
use super::{Isolation, Key, Op, Step, plain};
use pdxscript::script::syntax::{Entry, Kind, SyntaxNode, Value};
use std::collections::BTreeMap;

enum Task {
    Block(SyntaxNode, Layout),
    Entry(SyntaxNode),
    Emit(Op),
    Fallback(String, Vec<Task>),
    EndGuard(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Layout {
    Event,
    Callbacks,
    Choice,
    Option,
    Sequence,
}

fn key(node: &SyntaxNode) -> String {
    Entry::cast(node.clone())
        .and_then(|e| e.key())
        .map(|k| plain::text(k.syntax()).to_ascii_lowercase())
        .unwrap_or_default()
}

fn body(node: &SyntaxNode) -> Option<SyntaxNode> {
    match node.kind() {
        Kind::Block | Kind::Region => Some(node.clone()),
        Kind::Function => node.children().find(|child| child.kind() == Kind::Block),
        _ => Entry::cast(node.clone())?
            .value()
            .and_then(plain::block)
            .map(|b| b.syntax().clone()),
    }
}

fn iteration_count(block: &SyntaxNode) -> Option<u32> {
    let count = block.children().find(|n| key(n) == "count")?;
    plain::text(Entry::cast(count)?.value()?.syntax())
        .parse()
        .ok()
}

fn has_limit(node: &SyntaxNode) -> bool {
    body(node).is_some_and(|b| b.children().any(|n| key(&n) == "limit"))
}

fn assignment(node: SyntaxNode) -> Option<Entry> {
    let entry = Entry::cast(node)?;
    (entry.operator()?.syntax().text() == "=").then_some(entry)
}

fn only_test(node: &SyntaxNode) -> Option<Entry> {
    let mut tests = body(node)?.children();
    let first = tests.next()?;
    if tests.next().is_some() {
        return None;
    }
    assignment(first)
}

fn scalar(entry: &Entry) -> Option<String> {
    let Value::Scalar(value) = entry.value()? else {
        return None;
    };
    Some(plain::text(value.syntax()))
}

fn exists(test: &Entry) -> Option<String> {
    if key(test.syntax()) != "exists" {
        return None;
    }
    let value = scalar(test)?;
    if value.contains(['.', '@', '?', '|']) {
        return None;
    }
    crate::scope::target_name(&value).map(str::to_owned)
}

// The same proof is used for a positive guard and for a scripted trigger.
// A second predicate can fail even when the target exists.
pub(super) fn presence(node: SyntaxNode) -> Option<String> {
    let name = exists(&only_test(&node)?)?;
    (!name.contains('$')).then_some(name)
}

// On the false side of this exact guard there was no usable old target.
// Verify the selected operations too: an identically named data field is
// not an effect, and only the selected trigger definition can prove presence.
fn guarded_clear(node: &SyntaxNode, points: &BTreeMap<usize, Vec<Step>>) -> Option<Op> {
    let mut fields = body(assignment(node.clone())?.syntax())?.children();
    let limit = assignment(fields.next()?)?;
    let clear = assignment(fields.next()?)?;
    if fields.next().is_some()
        || key(limit.syntax()) != "limit"
        || key(clear.syntax()) != "clear_global_event_target"
    {
        return None;
    }
    let name = scalar(&clear)?;
    let at = usize::from(clear.value()?.syntax().text_range().start());
    if name.contains(['$', '@'])
        || !points
            .get(&at)?
            .iter()
            .any(|s| matches!(&s.op, Op::ClearGlobal(Some(id)) if *id == name))
    {
        return None;
    }
    let test = only_test(limit.syntax())?;
    let trigger = if exists(&test).as_ref() == Some(&name) {
        None
    } else {
        if !scalar(&test)?.eq_ignore_ascii_case("yes") {
            return None;
        }
        let at = usize::from(test.key()?.syntax().text_range().start());
        let trigger = points.get(&at)?.iter().find_map(|s| {
            if let Op::Call(call) = &s.op
                && let Key::Trigger(id) = &call.key
            {
                Some(id.clone())
            } else {
                None
            }
        })?;
        Some(trigger)
    };
    Some(Op::GuardedClear { name, trigger })
}

// Check the test itself at the entry, before excluding a fallback save
// that requires the previous object to be absent.
fn absent_target(limit: &SyntaxNode) -> Option<String> {
    let condition = assignment(limit.clone())?;
    for test in body(condition.syntax())?
        .children()
        .filter(|test| key(test) == "not")
    {
        if let Some(name) = exists(&only_test(assignment(test)?.syntax())?) {
            return Some(name);
        }
    }
    None
}

fn event_phase(key: &str) -> u8 {
    match key {
        "base" | "trigger" | "pre_triggers" | "mean_time_to_happen" => 0,
        "immediate" => 1,
        "option" => 3,
        "after" => 4,
        _ => 2,
    }
}

pub(super) fn order(
    owner: &Key,
    node: SyntaxNode,
    points: &BTreeMap<usize, Vec<Step>>,
    out: &mut Vec<Step>,
) {
    let layout = match owner {
        Key::Event(_) => Layout::Event,
        Key::Callback | Key::Initializer(_) => Layout::Callbacks,
        _ => Layout::Sequence,
    };
    let root = body(&node).unwrap_or(node);
    let mut stack = vec![Task::Block(root, layout)];
    // Keep the walk and the resulting program flat, even for very deep scripts.
    while let Some(task) = stack.pop() {
        match task {
            Task::Emit(op) => out.push(Step { site: None, op }),
            Task::Fallback(name, rest) => {
                stack.push(Task::EndGuard(out.len()));
                stack.extend(rest.into_iter().rev());
                out.push(Step {
                    site: None,
                    op: Op::Absent { name, end: 0 },
                });
            }
            Task::EndGuard(at) => {
                let end = out.len();
                if let Op::Guard { end: dest, .. } | Op::Absent { end: dest, .. } = &mut out[at].op
                {
                    *dest = end;
                }
            }
            Task::Entry(node) => {
                let range = node.text_range();
                let start = usize::from(range.start());
                let end = usize::from(range.end());
                if points.range(start..end).next().is_none() {
                    continue;
                }
                let child = body(&node);
                let until = child
                    .as_ref()
                    .map_or(end, |n| usize::from(n.text_range().start()));
                for (_, ops) in points.range(start..until) {
                    out.extend_from_slice(ops);
                }
                let Some(child) = child else { continue };
                let name = key(&node);
                let layout = match name.as_str() {
                    "option" => Layout::Option,
                    "random_list" | "locked_random_list" | "switch" | "inverted_switch" => {
                        Layout::Choice
                    }
                    _ => Layout::Sequence,
                };
                let count = matches!(name.as_str(), "while" | "repeat")
                    .then(|| iteration_count(&child))
                    .flatten();
                let inner = Task::Block(child, layout);
                if node.kind() == Kind::Region
                    && let Some(token) = node.first_token()
                {
                    let test = token.text().trim_start_matches("[[").trim_end_matches(']');
                    stack.extend([Task::EndGuard(out.len()), inner]);
                    out.push(Step {
                        site: None,
                        op: Op::Guard {
                            name: test.trim_start_matches('!').into(),
                            positive: !test.starts_with('!'),
                            end: 0,
                        },
                    });
                } else if matches!(name.as_str(), "tooltip" | "abort_effect" | "queue_actions") {
                    // A preview observes its incoming state. Queued fleet
                    // orders run later with an unknown input. Neither can
                    // synchronously write back into its caller.
                    stack.extend([
                        Task::Emit(Op::Restore),
                        inner,
                        Task::Emit(Op::Isolate(match name.as_str() {
                            "queue_actions" => Isolation::Queued,
                            "tooltip" => Isolation::Preview,
                            _ => Isolation::Abort,
                        })),
                    ]);
                } else if count == Some(0) {
                    continue;
                } else if count == Some(1) {
                    if has_limit(&node) {
                        stack.extend([
                            Task::Emit(Op::Join { skipped: true }),
                            inner,
                            Task::Emit(Op::Branch),
                        ]);
                    } else {
                        stack.push(inner);
                    }
                } else if name == "while" || name.starts_with("every_") || name == "repeat" {
                    let conditional = count.is_none() || has_limit(&node);
                    stack.extend([
                        Task::Emit(Op::Repeat { count, conditional }),
                        inner,
                        Task::Emit(Op::Loop),
                    ]);
                } else if name == "random" || name.starts_with("random_") && name != "random_list" {
                    stack.extend([
                        Task::Emit(Op::Join { skipped: true }),
                        inner,
                        Task::Emit(Op::Branch),
                    ]);
                } else {
                    stack.push(inner);
                }
            }
            Task::Block(node, layout) => {
                let mut children: Vec<_> = node.children().map(|n| (key(&n), n)).collect();
                match layout {
                    Layout::Event => children.sort_by_key(|(k, _)| event_phase(k)),
                    Layout::Option => children.sort_by_key(|(k, _)| {
                        !matches!(
                            k.as_str(),
                            "trigger" | "allow" | "exclusive_trigger" | "ai_chance"
                        )
                    }),
                    _ => children.sort_by_key(|(k, _)| k != "limit"),
                }
                let mut tasks = Vec::new();
                if matches!(layout, Layout::Choice | Layout::Callbacks) {
                    let mut arms = Vec::new();
                    for (name, child) in children {
                        if layout == Layout::Choice && name == "trigger" {
                            tasks.push(Task::Entry(child));
                        } else {
                            arms.push(child);
                        }
                    }
                    let skip =
                        layout == Layout::Choice && !arms.iter().any(|n| key(n) == "default");
                    alternatives(&mut tasks, arms, skip);
                } else {
                    let mut iter = children.into_iter().peekable();
                    let mut phase = 0;
                    let mut fallback = None;
                    while let Some((name, child)) = iter.next() {
                        if layout == Layout::Event {
                            let next = event_phase(&name);
                            if next == 1 && phase == 0 {
                                tasks.push(Task::Emit(Op::Immediate));
                            } else if next >= 2 && phase < 2 {
                                tasks.push(Task::Emit(Op::Display));
                            }
                            phase = next;
                        }
                        if name == "limit"
                            && let Some(absent) = absent_target(&child)
                        {
                            tasks.push(Task::Entry(child));
                            fallback = Some((tasks.len(), absent));
                        } else if name == "if" || (layout == Layout::Event && name == "option") {
                            let mut skipped = name == "if" && has_limit(&child);
                            let mut arms = vec![child];
                            while let Some((next, _)) = iter.peek() {
                                if !(if name == "option" {
                                    next == "option"
                                } else {
                                    matches!(next.as_str(), "else_if" | "else")
                                }) {
                                    break;
                                }
                                let (next, arm) = iter.next().unwrap();
                                skipped &= has_limit(&arm);
                                arms.push(arm);
                                if next == "else" {
                                    break;
                                }
                            }
                            let clear = if name == "if" && arms.len() == 1 {
                                guarded_clear(&arms[0], points)
                            } else {
                                None
                            };
                            alternatives(&mut tasks, arms, skipped);
                            if let Some(clear) = clear {
                                tasks.push(Task::Emit(clear));
                            }
                        } else {
                            tasks.push(Task::Entry(child));
                        }
                    }
                    if let Some((at, name)) = fallback {
                        let rest = tasks.split_off(at);
                        tasks.push(Task::Fallback(name, rest));
                    }
                }
                stack.extend(tasks.into_iter().rev());
            }
        }
    }
}

fn alternatives(tasks: &mut Vec<Task>, arms: Vec<SyntaxNode>, skipped: bool) {
    tasks.push(Task::Emit(Op::Branch));
    for (i, arm) in arms.into_iter().enumerate() {
        if i != 0 {
            tasks.push(Task::Emit(Op::Alternative));
        }
        tasks.push(Task::Entry(arm));
    }
    tasks.push(Task::Emit(Op::Join { skipped }));
}
