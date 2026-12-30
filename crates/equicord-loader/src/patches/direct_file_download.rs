use std::collections::BTreeSet;
use std::ops::ControlFlow;

use serde_json::json;

use super::locate::functions_referencing;
use crate::api::settings_model;
use crate::plugins::natives;
use crate::utils::flow::{self, Holder, Value};
use crate::utils::image::{Callees, Image, Slots};
use crate::utils::ops::{Op, Target};

pub(super) fn locate(image: &Image, open_url: usize) -> Result<usize, String> {
    let menus = functions_referencing(image, b"PREVIEW_WRAP");
    let mut sites = BTreeSet::new();
    for renderer in functions_referencing(image, b"text-whole-more") {
        for host in image.callees(renderer, Callees::CODE_CALLS) {
            let Some((start, end)) = image.function_bounds(host) else {
                continue;
            };
            let tables = flow::addresses(image, start, end);
            let builds_menu = tables.iter().any(|&(_, table)| {
                image.slot(table + 24, Slots::InCode).is_some_and(|callback| {
                    image
                        .callees(callback, Callees::CODE_CALLS)
                        .iter()
                        .any(|f| menus.contains(f))
                })
            });
            if !builds_menu {
                continue;
            }
            for (_, table) in tables {
                let Some(callback) = image.slot(table + 32, Slots::InCode) else {
                    continue;
                };
                let Some((start, end)) = image.function_bounds(callback) else {
                    continue;
                };
                let mut download = false;
                flow::walk::<()>(image, start, end, |ins, state| {
                    match ins.op {
                        Op::Compare { lhs, rhs } => {
                            let id = Value::Constant(u64::from_le_bytes(*b"download"));
                            download |= state.operand(lhs) == id || state.operand(rhs) == id;
                        }
                        Op::Call(target) if download && state.argument(2) == Value::Argument(2) => {
                            let dest = match target {
                                Target::Direct(address) => Some(address),
                                Target::Slot(slot) => image.slot(slot, Slots::InCode),
                                _ => None,
                            };
                            if dest == Some(open_url)
                                && [state.argument(0), state.argument(1)].iter().all(|arg| {
                                    matches!(
                                        arg,
                                        Value::Loaded {
                                            from: Holder::Stack,
                                            size: 8,
                                            ..
                                        }
                                    )
                                })
                            {
                                sites.insert(ins.at);
                            }
                        }
                        _ => {}
                    }
                    ControlFlow::Continue(())
                });
            }
        }
    }
    if sites.len() != 1 {
        return Err(format!("expected one preview download call, found {}", sites.len()));
    }
    Ok(sites.pop_first().unwrap())
}

pub(super) fn save(url: &str) -> bool {
    settings_model::get_or("plugins.DirectFileDownload.enabled", false)
        && matches!(
            natives::call("downloadAttachment", &json!([url])),
            Ok(serde_json::Value::Bool(true))
        )
}
