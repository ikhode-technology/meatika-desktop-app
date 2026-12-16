// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! Topping up the account's tokens from the app, as the website's account
//! menu does: the plans the API sells, then a Bakong KHQR code for the one
//! chosen, which any Cambodian banking app pays. The code is good for two
//! minutes; while it is up, the API is asked every few seconds whether the
//! payment came, and once it has, the balance in the account menu is asked
//! for again and the sheet closes.

use meatika_host::cloud::{Api, Failure};
use serde_json::Value;

use crate::host::on_ui;
use crate::i18n::{t, tf};
use crate::panes::Msg;
use crate::panes::account::AccountMsg;
use crate::studio::Studio;
use crate::ui::{TopUpPhase, TopUpPlanData, TopUpSheetData};

/// How long a code is good for, as the website gives it.
const LIFETIME: i32 = 120;
/// Seconds between asking whether the payment came.
const ASK_EVERY: i32 = 3;

/// What the top-up sheet is told.
#[derive(Debug)]
pub enum TopUpMsg {
    /// The account menu's Add tokens.
    Open,
    /// The sheet's ×.
    Dismiss,
    /// The plans the API sells, or why it would not say.
    Plans(u32, Result<Vec<Plan>, String>),
    /// A plan's Top up.
    Choose(usize),
    /// The API's bill for it: the code to show.
    Billed(u32, Result<Bill, String>),
    /// Back from the code to the plans.
    Back,
    /// A new code for the same plan.
    Refresh,
    /// A second has gone by while a code is up.
    Tick,
    /// Whether the bill is paid, and which code it was asked for.
    Checked(u32, Result<bool, String>),
    /// The code's Open in Bakong.
    OpenBank,
}

/// A plan the API sells.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// Dollars, as the API wrote them: what is sent back to buy it.
    amount: String,
    tokens: f64,
    months: u32,
    popular: bool,
}

impl Plan {
    fn dollars(&self) -> f64 {
        self.amount.parse().unwrap_or(0.0)
    }
}

/// A bill the API made for a plan.
#[derive(Clone, Debug, PartialEq)]
pub struct Bill {
    qr: String,
    link: Option<String>,
    md5: String,
    number: String,
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    #[default]
    Loading,
    Plans,
    Paying,
    Expired,
}

/// The sheet's state.
#[derive(Default)]
pub struct TopUpPane {
    open: bool,
    phase: Phase,
    plans: Vec<Plan>,
    /// The plan a bill is for, or is being made for.
    chosen: Option<usize>,
    /// A bill is being asked for.
    billing: bool,
    bill: Option<Bill>,
    qr: Option<slint::Image>,
    left: i32,
    /// A check is out: another is not sent on top of it.
    checking: bool,
    /// Counts each sheet opening and each bill, so an answer that comes
    /// back after it stopped mattering is dropped.
    attempt: u32,
    error: String,
}

/// The website's plans, for when the API does not list its own.
fn fallback() -> Vec<Plan> {
    [
        ("2.99", 30000.0, 1, false),
        ("4.99", 57000.0, 1, false),
        ("9.99", 125000.0, 1, false),
        ("14.99", 195000.0, 1, true),
        ("19.99", 270000.0, 2, false),
        ("39.99", 600000.0, 2, false),
    ]
    .into_iter()
    .map(|(amount, tokens, months, popular)| Plan {
        amount: amount.to_owned(),
        tokens,
        months,
        popular,
    })
    .collect()
}

/// A number the API wrote as a string (a Decimal) or as a number.
fn number(value: &Value) -> Option<f64> {
    match value {
        Value::String(text) => text.trim().parse().ok(),
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

/// The plans in `/billing/subscription`'s answer; the website's when it
/// names none.
fn plans(body: &str) -> Vec<Plan> {
    let read: Option<Vec<Plan>> = serde_json::from_str::<Value>(body).ok().and_then(|json| {
        let options = json.get("subscription_options")?.as_array()?;
        Some(
            options
                .iter()
                .filter_map(|option| {
                    let amount = option.get("amount")?;
                    let dollars = number(amount)?;
                    if dollars <= 0.0 {
                        return None;
                    }
                    Some(Plan {
                        amount: match amount {
                            Value::String(text) => text.trim().to_owned(),
                            _ => format!("{dollars}"),
                        },
                        tokens: option.get("tokens").and_then(number).unwrap_or(0.0),
                        months: option
                            .get("duration_months")
                            .and_then(Value::as_u64)
                            .map_or(1, |months| months.max(1) as u32),
                        popular: option
                            .get("is_popular")
                            .or_else(|| option.get("isPopular"))
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    })
                })
                .collect(),
        )
    });
    match read {
        Some(read) if !read.is_empty() => read,
        _ => fallback(),
    }
}

/// The bill in `/payments/bakong/top-up`'s answer.
fn bill(body: &str) -> Option<Bill> {
    let json: Value = serde_json::from_str(body).ok()?;
    let text = |key: &str| {
        json.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    Some(Bill {
        qr: text("qr_string")?,
        link: text("deeplink").filter(|link| link.starts_with("https://")),
        md5: text("md5").unwrap_or_default(),
        number: text("bill_number").unwrap_or_default(),
    })
}

/// Whether `/payments/bakong/top-up/verify`'s answer says it is paid.
fn paid(body: &str) -> bool {
    let Ok(json) = serde_json::from_str::<Value>(body) else {
        return false;
    };
    let yes = |key: &str| json.get(key).and_then(Value::as_bool).unwrap_or(false);
    yes("paid")
        || yes("credited")
        || matches!(
            json.get("status").and_then(Value::as_str),
            Some("success" | "paid" | "credited")
        )
}

/// `text` as a QR code, black on white with a quiet border, `scale`
/// pixels to a module.
fn qr_image(text: &str, scale: u32) -> Option<slint::Image> {
    use qrcodegen::{QrCode, QrCodeEcc};
    let code = QrCode::encode_text(text, QrCodeEcc::Medium).ok()?;
    let border = 2;
    let modules = code.size() as u32 + border * 2;
    let side = modules * scale;
    let mut buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(side, side);
    let pixels = buffer.make_mut_slice();
    for y in 0..side {
        for x in 0..side {
            let mx = (x / scale) as i32 - border as i32;
            let my = (y / scale) as i32 - border as i32;
            let dark = code.get_module(mx, my);
            let value = if dark { 0 } else { 255 };
            pixels[(y * side + x) as usize] = slint::Rgba8Pixel {
                r: value,
                g: value,
                b: value,
                a: 255,
            };
        }
    }
    Some(slint::Image::from_rgba8(buffer))
}

/// What went wrong, as the person reads it.
fn said(failure: Failure) -> String {
    match failure {
        Failure::SignedOut => t("topUp.signIn"),
        Failure::Refused {
            message: Some(message),
            ..
        } => message,
        Failure::Unreached(why) => {
            log::info!("top up: unreached: {why}");
            t("account.unreachable")
        }
        other => {
            log::info!("top up: {other}");
            t("topUp.failed")
        }
    }
}

/// Runs `work` on a thread of its own and hands its answer to the window.
fn spawn(name: &str, work: impl FnOnce() -> Msg + Send + 'static) {
    let started = std::thread::Builder::new()
        .name(format!("meatika {name}"))
        .spawn(move || {
            let msg = work();
            on_ui(move |studio, _, _| studio.handle(msg));
        });
    if let Err(why) = started {
        log::warn!("top up: could not start a thread: {why}");
    }
}

impl TopUpPane {
    /// Handles one message.
    pub fn update(&mut self, msg: TopUpMsg, studio: &mut Studio) {
        match msg {
            TopUpMsg::Open => {
                let api = Api::new(&studio.host.dirs);
                if !api.signed_in() {
                    studio.handle(Msg::Account(AccountMsg::SignIn));
                    return;
                }
                self.attempt += 1;
                self.open = true;
                self.phase = Phase::Loading;
                self.reset_bill();
                self.chosen = None;
                self.error.clear();
                let attempt = self.attempt;
                spawn("plans", move || {
                    let answer = api.get("billing/subscription").map(|body| plans(&body));
                    let answer = match answer {
                        Ok(plans) => Ok(plans),
                        // The sheet still sells the website's plans: the
                        // bill is what needs the API.
                        Err(Failure::Unreached(why)) => {
                            log::info!("top up: no plans from the API: {why}");
                            Ok(fallback())
                        }
                        Err(failure) => Err(said(failure)),
                    };
                    Msg::TopUp(TopUpMsg::Plans(attempt, answer))
                });
            }
            TopUpMsg::Dismiss => {
                self.open = false;
                self.attempt += 1;
                self.reset_bill();
            }
            TopUpMsg::Plans(attempt, answer) => {
                if attempt != self.attempt {
                    return;
                }
                match answer {
                    Ok(plans) => {
                        self.plans = plans;
                        self.phase = Phase::Plans;
                    }
                    Err(why) => {
                        self.plans = fallback();
                        self.phase = Phase::Plans;
                        self.error = why;
                    }
                }
            }
            TopUpMsg::Choose(index) => {
                if self.billing || index >= self.plans.len() {
                    return;
                }
                self.chosen = Some(index);
                self.ask_for_bill(studio);
            }
            TopUpMsg::Refresh => {
                if self.billing || self.chosen.is_none() {
                    return;
                }
                self.ask_for_bill(studio);
            }
            TopUpMsg::Billed(attempt, answer) => {
                if attempt != self.attempt {
                    return;
                }
                self.billing = false;
                match answer {
                    Ok(bill) => {
                        self.qr = qr_image(&bill.qr, 6);
                        self.bill = Some(bill);
                        self.left = LIFETIME;
                        self.checking = false;
                        self.phase = Phase::Paying;
                        self.error.clear();
                    }
                    Err(why) => {
                        self.error = why;
                        if self.phase == Phase::Expired {
                            return;
                        }
                        self.phase = Phase::Plans;
                    }
                }
            }
            TopUpMsg::Back => {
                self.attempt += 1;
                self.reset_bill();
                self.phase = Phase::Plans;
            }
            TopUpMsg::Tick => {
                if self.phase != Phase::Paying {
                    return;
                }
                self.left -= 1;
                if self.left <= 0 {
                    self.phase = Phase::Expired;
                    self.left = 0;
                    return;
                }
                if (LIFETIME - self.left) % ASK_EVERY == 1 && !self.checking {
                    self.check(studio);
                }
            }
            TopUpMsg::Checked(attempt, answer) => {
                if attempt != self.attempt {
                    return;
                }
                self.checking = false;
                match answer {
                    Ok(true) => {
                        let tokens = self
                            .chosen
                            .and_then(|index| self.plans.get(index))
                            .map(|plan| crate::studio::keyframes::tokens_shown(&format!("{}", plan.tokens)));
                        log::info!("top up: paid");
                        self.open = false;
                        self.attempt += 1;
                        self.reset_bill();
                        studio.notify(
                            &match tokens {
                                Some(tokens) => tf("topUp.done", &[&tokens]),
                                None => t("topUp.doneNoCount"),
                            },
                            false,
                        );
                        studio.handle(Msg::Account(AccountMsg::Balance));
                    }
                    Ok(false) => {}
                    Err(why) => log::info!("top up: check failed: {why}"),
                }
            }
            TopUpMsg::OpenBank => {
                if let Some(link) = self.bill.as_ref().and_then(|bill| bill.link.clone())
                    && let Err(why) = crate::platform::open_link(&link)
                {
                    log::warn!("top up: the bank link would not open: {why}");
                }
            }
        }
    }

    fn reset_bill(&mut self) {
        self.billing = false;
        self.bill = None;
        self.qr = None;
        self.left = 0;
        self.checking = false;
    }

    fn ask_for_bill(&mut self, studio: &Studio) {
        let Some(plan) = self.chosen.and_then(|index| self.plans.get(index)) else {
            return;
        };
        self.attempt += 1;
        self.billing = true;
        self.error.clear();
        let attempt = self.attempt;
        let api = Api::new(&studio.host.dirs);
        let amount = plan.dollars();
        spawn("top up", move || {
            let body = serde_json::json!({ "amount": amount }).to_string();
            let answer = api
                .post_json("payments/bakong/top-up", &body)
                .map_err(said)
                .and_then(|body| bill(&body).ok_or_else(|| t("topUp.failed")));
            Msg::TopUp(TopUpMsg::Billed(attempt, answer))
        });
    }

    fn check(&mut self, studio: &Studio) {
        let Some(bill) = self.bill.clone() else {
            return;
        };
        self.checking = true;
        let attempt = self.attempt;
        let api = Api::new(&studio.host.dirs);
        spawn("top up check", move || {
            let body = serde_json::json!({ "md5": bill.md5, "bill_number": bill.number })
                .to_string();
            let answer = api
                .post_json("payments/bakong/top-up/verify", &body)
                .map(|body| paid(&body))
                .map_err(|failure| failure.to_string());
            Msg::TopUp(TopUpMsg::Checked(attempt, answer))
        });
    }

    /// What the sheet shows.
    pub fn data(&self) -> TopUpSheetData {
        let base = self
            .plans
            .first()
            .map(|plan| plan.tokens / plan.dollars().max(0.01))
            .unwrap_or(0.0);
        let plans: Vec<TopUpPlanData> = self
            .plans
            .iter()
            .enumerate()
            .map(|(index, plan)| {
                let rate = plan.tokens / plan.dollars().max(0.01);
                let percent = if index == 0 || base <= 0.0 {
                    100
                } else {
                    (rate / base * 100.0).round() as i32
                };
                TopUpPlanData {
                    price: if plan.months > 1 {
                        tf("topUp.perMonths", &[&plan.amount, &plan.months.to_string()])
                    } else {
                        tf("topUp.perMonth", &[&plan.amount])
                    }
                    .into(),
                    tokens: tf(
                        "account.tokens",
                        &[&crate::studio::keyframes::tokens_shown(&format!("{}", plan.tokens))],
                    )
                    .into(),
                    rate: format!("{percent}%").into(),
                    popular: plan.popular,
                    busy: self.billing && self.chosen == Some(index),
                }
            })
            .collect();
        TopUpSheetData {
            open: self.open,
            phase: match self.phase {
                Phase::Loading => TopUpPhase::Loading,
                Phase::Plans => TopUpPhase::Plans,
                Phase::Paying => TopUpPhase::Paying,
                Phase::Expired => TopUpPhase::Expired,
            },
            plans: std::rc::Rc::new(slint::VecModel::from(plans)).into(),
            qr: self.qr.clone().unwrap_or_default(),
            left: self.left,
            price: self
                .chosen
                .and_then(|index| self.plans.get(index))
                .map(|plan| format!("${}", plan.amount))
                .unwrap_or_default()
                .into(),
            has_link: self.bill.as_ref().is_some_and(|bill| bill.link.is_some()),
            billing: self.billing,
            error: self.error.clone().into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_apis_plans_are_read_as_the_website_reads_them() {
        let body = r#"{"tokens":"10","subscription_options":[
            {"amount":"2.99","tokens":"30000.00","label":"2.99$ / ខែ","is_popular":false,"duration_months":1},
            {"amount":"14.99","tokens":"195000.00","is_popular":true,"duration_months":1},
            {"amount":19.99,"tokens":270000,"duration_months":2},
            {"amount":"0","tokens":"5"}]}"#;
        let read = plans(body);
        assert_eq!(read.len(), 3);
        assert_eq!(read[0].amount, "2.99");
        assert_eq!(read[0].tokens, 30000.0);
        assert!(read[1].popular);
        assert_eq!(read[2].amount, "19.99");
        assert_eq!(read[2].months, 2);
    }

    #[test]
    fn with_no_plans_from_the_api_the_websites_are_sold() {
        assert_eq!(plans(r#"{"subscription_options":[]}"#), fallback());
        assert_eq!(plans("not json"), fallback());
        assert_eq!(fallback().len(), 6);
        assert!(fallback()[3].popular);
    }

    #[test]
    fn a_bill_needs_its_code_and_keeps_only_a_safe_link() {
        let body = r#"{"topup_id":7,"qr_string":"000201010212","deeplink":"https://bakong.page.link/x",
            "md5":"abc","bill_number":"TP1-2-3"}"#;
        let read = bill(body).expect("a bill");
        assert_eq!(read.qr, "000201010212");
        assert_eq!(read.link.as_deref(), Some("https://bakong.page.link/x"));
        assert_eq!(read.md5, "abc");
        assert_eq!(read.number, "TP1-2-3");
        let odd = bill(r#"{"qr_string":"x","deeplink":"file:///etc/passwd"}"#).expect("a bill");
        assert_eq!(odd.link, None);
        assert_eq!(bill(r#"{"md5":"abc"}"#), None);
    }

    #[test]
    fn paid_is_read_from_any_of_the_answers_ways_of_saying_it() {
        assert!(paid(r#"{"paid":true,"credited":false,"status":"pending"}"#));
        assert!(paid(r#"{"paid":false,"credited":true}"#));
        assert!(paid(r#"{"status":"credited"}"#));
        assert!(!paid(r#"{"paid":false,"credited":false,"status":"pending"}"#));
        assert!(!paid("oops"));
    }

    #[test]
    fn a_code_is_drawn_square_with_a_white_border() {
        let image = qr_image("000201010212", 4).expect("encodes");
        let size = image.size();
        assert_eq!(size.width, size.height);
        assert!(size.width >= (21 + 4) * 4);
    }
}
