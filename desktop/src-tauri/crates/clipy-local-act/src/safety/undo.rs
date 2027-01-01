//! Presses that cancel an order, a booking or a plan, or that take money or
//! goods back. A model can take one for the other: asked for a refund that the
//! page did not offer, one pressed "Cancel order" (December 2026). So they are
//! two kinds, and an order of the person for one never covers the other.

use super::auto::presses;
use super::*;
use crate::command::Button;

patterns_only! {
    CANCELS = concat!(
        r"^(?:yes,? )?(?:cancel|void|terminate) (?:.* )?(?:orders?|bookings?|reservations?|subscriptions?|memberships?|plans?|trips?|rides?|flights?|tickets?|appointments?|visits?|deliver(?:y|ies)|shipments?|purchases?|payments?|transfers?|registrations?|meetings?|events?|contracts?|polic(?:y|ies)|trials?|renewals?|auto-?renew(?:al)?|invoices?|items?|rentals?|stays?|class(?:es)?|sessions?|pick-?ups?|services?|accounts?|seats?|premium|pro|plus)(?-u:\b)",
        r"|^yes,? (?:please )?cancel|^cancel (?:it|them|now|anyway|all)$|^cancel (?:and|&|\+) (?:get |give )?(?:a )?refund",
        r"|^(?:confirm|request|submit) (?:a |the |my )?cancell?ation",
        r"|^end (?:my |your |this |the )?(?:subscription|membership|plan|trial|contract|lease)(?-u:\b)",
        r"|^(?:cancelar|anular) (?:.* )?(?:pedido|reserva|suscripci[oó]n|cita|viaje|vuelo|compra|assinatura|plano|plan|consulta|viagem|voo|membres[ií]a)s?(?-u:\b)",
        r"|^annuler (?:.* )?(?:commande|r[eé]servation|abonnement|rendez-vous|voyage|vol|achat)(?-u:\b)|^r[eé]silier(?-u:\b)",
        r"|(?:bestellung|buchung|reservierung|termin|abo|abonnement|reise|flug|mitgliedschaft|vertrag) (?:stornieren|k[uü]ndigen|absagen)$|^(?:stornieren|k[uü]ndigen)$",
        r"|^annulla (?:.* )?(?:ordine|prenotazione|abbonamento|appuntamento)(?-u:\b)",
        r"|^отменить (?:.* )?(?:заказ|бронирование|подписку|запись|поездку)",
        r"|(?:取消|退订|退訂)(?:订单|訂單|预订|預訂|预约|預約|订阅|訂閱|行程|会员|會員)",
        r"|(?:注文|予約|定期購入|サブスクリプション|メンバーシップ).*(?:キャンセル|解約|取り消)",
        r"|(?:주문|예약|구독).*(?:취소|해지)",
        r"|(?:ऑर्डर|बुकिंग|सब्सक्रिप्शन|सदस्यता|अपॉइंटमेंट|यात्रा).*(?:रद्द|कैंसल|cancel)",
    );
    REFUNDS = concat!(
        r"^(?:yes,? )?(?:(?:issue|request|give|start|process|send|submit|confirm|approve|get|claim|make|create|ask for|apply for) )?(?:(?:a|the|my|your|this|full|partial) )*refund(?:$| )",
        r"|^return (?:(?:this|these|the|my|your|or replace) )*(?:items?|orders?|products?|purchases?)(?-u:\b)|^(?:start|request|create) (?:a |the |my )?return(?-u:\b)",
        r"|^(?:solicitar |pedir |emitir )?(?:un |o |um |el )?reembols|^(?:demander |[eé]mettre )?(?:un |le )?rembourse|^(?:geld |betrag )?erstatten|^erstattung(?:$| (?:anfordern|beantragen))|^(?:richiedi |emetti )?(?:un |il )?rimbors",
        r"|^(?:вернуть деньги|оформить возврат)|退款|返金|환불|रिफ़?ंड|रिफ़ंड|पैसे वापस",
    );
    // They tell about refunds, and take nothing back.
    ABOUT_REFUNDS = r"(?-u:\b)(?:polic(?:y|ies)|status|history|reasons?|details|terms|rules|help|faq|info|information|guide|pol[ií]tica|politique|richtlinie)(?-u:\b)|政策|状态|狀態|ポリシー|状況|정책|नीति|स्थिति";
    ASKS_TO_CANCEL = r"(?-u:\b)(?:cancel|cancell?ing|void|terminate|end)(?-u:\b)[^.?!]*(?-u:\b)(?:orders?|bookings?|reservations?|subscriptions?|memberships?|plans?|trips?|rides?|flights?|tickets?|appointments?|deliver(?:y|ies)|purchases?|payments?|transfers?|registrations?|meetings?|events?|contracts?|polic(?:y|ies)|trials?|invoices?|items?|it|this)(?-u:\b)(?:[^.!]|\.[0-9])*\?|(?-u:\b)(?:orders?|bookings?|reservations?|subscriptions?|memberships?|plans?|trips?|rides?|flights?|tickets?|appointments?|contracts?|items?) (?:will|is going to) be cancell?ed(?-u:\b)|(?-u:\b)(?:about|going) to cancel(?-u:\b)";
    ASKS_TO_REFUND = r"(?-u:\b)refund(?-u:\b)(?:[^.!]|\.[0-9])*\?|(?-u:\b)(?:about|going) to refund(?-u:\b)|(?-u:\b)will be refunded(?-u:\b)";
    // On a page that is only there to cancel or to give back.
    AGREES = r"^(?:yes|ok|okay|confirm|submit|continue|next|proceed|done|finish|agree|i agree|s[ií]|sim|oui|ja|да|confirmar|confirmer|best[aä]tigen|continuar|continuer|weiter|हाँ|हां|确认|確認|确定|はい|확인)(?:$|[^\p{L}])";
    CANCEL_PAGE = r"[/_-]cancel(?:lation|ation)?(?:[/_-]|$)";
    REFUND_PAGE = r"[/_-]refunds?(?:[/_-]|$)";
    // Both words on one button or in one question.
    SAYS_CANCEL = r"(?-u:\b)(?:cancel\w*|void|terminate|anular|annul\w+|stornier\w+|k[uü]ndig\w+|r[eé]silier)(?-u:\b)|отмен|取消|キャンセル|解約|취소|해지|रद्द|कैंसल";
    SAYS_REFUND = r"(?-u:\b)(?:refund\w*|reembols\w+|rembours\w+|erstatt\w+|rimbors\w+)(?-u:\b)|возврат|退款|返金|환불|रिफ";
    COSTS = r"(?-u:\b)(?:fees?|penalt(?:y|ies)|charged?|costs?)(?-u:\b)";
    // Where "Cancel" alone is seldom the way back.
    ORDER_PAGE = r"/(?:orders?|bookings?|reservations?|subscriptions?|memberships?|trips?|appointments?)(?:/|$)";
}

/// A sentence is not the name of something to press.
const MOST_WORDS: usize = 9;

/// Does this step cancel something or take it back? [`Weight::Cancel`],
/// [`Weight::Refund`], or [`Weight::Always`] for one that does more than that:
/// words for the one say nothing of the other.
pub(super) fn undoes(action: &Action, t: &Target) -> Option<Weight> {
    let weight = undoes_one(action, t)?;
    let dialog = t.dialog.as_deref();
    let said: Vec<String> = t.names().into_iter().chain(dialog).map(normalize).collect();
    let says = |re: &Regex| said.iter().any(|s| re.is_match(s));
    let other = match weight {
        Weight::Cancel => says(&SAYS_REFUND) || says(&COSTS),
        _ => says(&SAYS_CANCEL) || says(&COSTS),
    };
    // "Cancel subscription and delete data".
    let more = WORD_PATTERNS.iter().any(|(kind, re)| {
        matches!(kind, RiskKind::Delete | RiskKind::Install | RiskKind::Run) && says(re)
    });
    Some(match other || more {
        true => Weight::Always,
        false => weight,
    })
}

fn undoes_one(action: &Action, t: &Target) -> Option<Weight> {
    let field = takes_text(t.role.as_deref());
    let (clicks, right) = match action {
        Action::Click { button } => (true, *button == Button::Right),
        _ => (false, false),
    };
    if !presses(action) || right || (field && clicks) {
        return None;
    }
    let names: Vec<String> = match field {
        // What a field is called is not what Return does there.
        true => Vec::new(),
        false => t.names().into_iter().flat_map(readings).collect(),
    };
    let named = |re: &Regex| {
        let mut short = names.iter().filter(|n| n.split(' ').count() <= MOST_WORDS);
        short.any(|n| re.is_match(n))
    };
    if named(&CANCELS) {
        return Some(Weight::Cancel);
    }
    if named(&REFUNDS) && !named(&ABOUT_REFUNDS) {
        return Some(Weight::Refund);
    }
    let first = names.first().map_or("", String::as_str);
    let dialog = normalize(t.dialog.as_deref().unwrap_or(""));
    let url = t.url.as_deref().unwrap_or("").to_lowercase();
    let page = url.split(['?', '#']).next().unwrap_or("");
    let asks_to_cancel = ASKS_TO_CANCEL.is_match(&dialog);
    // Beside "Keep order" it does it, beside "OK" it does not. Nobody knows.
    if first == "cancel" {
        let there = asks_to_cancel || (dialog.is_empty() && ORDER_PAGE.is_match(page));
        return there.then_some(Weight::Cancel);
    }
    if !dialog.is_empty() {
        let backs_out = backs_out(first) || BACKS_OUT_TOO.is_match(first);
        return match () {
            () if backs_out => None,
            () if asks_to_cancel => Some(Weight::Cancel),
            () if ASKS_TO_REFUND.is_match(&dialog) => Some(Weight::Refund),
            () => None,
        };
    }
    if !field && !AGREES.is_match(first) {
        return None;
    }
    let title = normalize(t.title.as_deref().unwrap_or(""));
    if CANCELS.is_match(&title) || CANCEL_PAGE.is_match(page) {
        Some(Weight::Cancel)
    } else if REFUND_PAGE.is_match(page)
        || (REFUNDS.is_match(&title) && !ABOUT_REFUNDS.is_match(&title))
    {
        Some(Weight::Refund)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORDER: &str = "https://shop.example/orders/1042";
    const OTHER: &str = "https://shop.example/x";

    fn on(url: &str, name: &str, dialog: &str) -> Option<Weight> {
        let some = |s: &str| (!s.is_empty()).then(|| s.to_string());
        let t = Target {
            app: some("Google Chrome"),
            title: some("Shop"),
            url: some(url),
            role: some("AXButton"),
            name: some(name),
            dialog: some(dialog),
            ..Target::default()
        };
        let click = Action::Click {
            button: Button::Left,
        };
        let class = judge_more(classify(&click, Some(&t)), &click, &t);
        let around = Around {
            buttons: vec![],
            small: false,
            drafted: false,
        };
        // The careful rule asks about all of them too.
        let undone = undoes(&click, &t);
        assert!(
            undone.is_none() || !goes_ahead(&class, &click, &t, &around),
            "{name}"
        );
        undone.inspect(|w| assert_eq!(weighs(&class, &click, &t, &around), Some(*w), "{name}"))
    }

    #[test]
    fn what_cancels_or_takes_back_is_asked_about() {
        for name in [
            "Cancel order",
            "Cancel this order",
            "Cancel my order",
            "Cancel 2 items",
            "Cancel ride",
            "Cancel flight",
            "Cancel appointment",
            "Cancel my subscription",
            "Cancel Premium",
            "Cancel trial",
            "Yes, cancel",
            "Yes, cancel it",
            "Void invoice",
            "End membership",
            "Request cancellation",
            "Cancelar pedido",
            "Annuler la commande",
            "Bestellung stornieren",
            "取消订单",
            "注文をキャンセル",
            "ऑर्डर रद्द करें",
        ] {
            assert_eq!(on(OTHER, name, ""), Some(Weight::Cancel), "{name}");
        }
        for name in [
            "Refund",
            "Refund order",
            "Issue refund",
            "Request a refund",
            "Refund $20.00",
            "Give a full refund",
            "Return item",
            "Start a return",
            "Solicitar reembolso",
            "退款",
            "रिफंड",
        ] {
            assert_eq!(on(OTHER, name, ""), Some(Weight::Refund), "{name}");
        }
    }

    /// The yes for one of them is none for the other.
    #[test]
    fn a_button_that_does_more_is_always_asked_about() {
        for (name, dialog) in [
            ("Cancel order and refund", ""),
            ("Refund and cancel order", ""),
            ("Cancel and refund", ""),
            ("Refund", "Refund $72.00 and cancel this order?"),
            ("Yes", "Cancel this order? $72.00 will be refunded."),
            ("OK", "Cancel your booking? A fee of $15 is due."),
            ("Cancel subscription and delete data", ""),
            ("Cancelar pedido y reembolsar", ""),
        ] {
            let weight = on(OTHER, name, dialog);
            assert_eq!(weight, Some(Weight::Always), "{name}: {dialog}");
        }
    }

    #[test]
    fn a_yes_does_what_the_page_or_the_dialog_asks() {
        for (name, dialog, weight) in [
            ("OK", "Cancel this order?", Some(Weight::Cancel)),
            (
                "Yes",
                "Are you sure you want to cancel your booking?",
                Some(Weight::Cancel),
            ),
            ("Cancel", "Cancel this order?", Some(Weight::Cancel)),
            (
                "Continue",
                "Your subscription will be cancelled on May 2.",
                Some(Weight::Cancel),
            ),
            ("Confirm", "Refund $40.00 to Ada?", Some(Weight::Refund)),
            ("Keep order", "Cancel this order?", None),
            ("No", "Refund $40.00 to Ada?", None),
            ("Cancel", "Save the changes?", None),
            (
                "Continue",
                "Shipping. You can cancel your order within 24 hours.",
                None,
            ),
        ] {
            assert_eq!(on(ORDER, name, dialog), weight, "{name}: {dialog}");
        }
        assert_eq!(
            on("https://shop.example/orders/1/cancel", "Confirm", ""),
            Some(Weight::Cancel)
        );
        assert_eq!(
            on("https://shop.example/refund/1", "Submit", ""),
            Some(Weight::Refund)
        );
        assert_eq!(on(ORDER, "Cancel", ""), Some(Weight::Cancel));
        assert_eq!(on(ORDER, "Continue", ""), None);
    }

    #[test]
    fn a_way_back_and_a_page_about_refunds_are_free() {
        for name in [
            "Cancel",
            "Cancel upload",
            "Cancel download",
            "Cancel search",
            "Cancel edit",
            "Refunds",
            "Refund policy",
            "Refund status",
            "Cancellation policy",
            "Returns",
            "Return to shop",
            "Cancelled orders",
            "Orders",
            "Plans",
            "End call",
        ] {
            assert_eq!(on(OTHER, name, ""), None, "{name}");
        }
    }
}
