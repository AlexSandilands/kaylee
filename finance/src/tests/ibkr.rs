//! The IBKR run against a fake Flex Web Service: the two requests it makes, what a report becomes, what it refuses
//! and why, what the answers show, and that the token never leaks. The report is made up, in the shape that
//! open-source clients of the service document; `docs/finance.md` says what was not checked against the real one.

use std::sync::{Arc, Mutex};

use axum::{Router, extract::State, http::Uri, response::IntoResponse};
use serde_json::{Value, json};

use super::{fixtures, *};
use crate::{
    error::{Failure, Kind},
    ibkr::{client, sync::FlexSync},
    query::{self, Ctx},
    secret::FlexToken,
};

/// Added to the settings by the tests of an account read from IBKR.
pub const SETTING: &str = r#"
[ibkr]
query_id = "987654"
token_expires_on = "2027-12-01"

[[account]]
name = "Interactive Brokers"
role = "brokerage"
source = "ibkr"
"#;

const READY: &str = "<FlexStatementResponse timestamp='19 December, 2026'><Status>Success</Status>\
    <ReferenceCode>5550001</ReferenceCode><Url>https://evil.example/GetStatement</Url></FlexStatementResponse>";

const POSITIONS: &str = r#"
<OpenPosition accountId="U1234567" acctAlias="mine" currency="USD" fxRateToBase="1.7" assetCategory="STK" symbol="VTI"
  description="VANGUARD TOTAL STOCK MKT ETF" conid="12340041" listingExchange="ARCA" reportDate="2026-12-18"
  position="12.5" markPrice="285.1234" positionValue="3564.0425" costBasisPrice="210.505050505"
  fifoPnlUnrealized="932.729368688" levelOfDetail="SUMMARY" />
<OpenPosition accountId="U1234567" acctAlias="mine" currency="USD" fxRateToBase="1.7" assetCategory="STK" symbol="VTI"
  description="VANGUARD TOTAL STOCK MKT ETF" conid="12340041" listingExchange="ARCA" reportDate="2026-12-18"
  position="12.5" markPrice="285.1234" positionValue="3564.0425" costBasisPrice="210.505050505"
  fifoPnlUnrealized="932.729368688" levelOfDetail="LOT" />
<OpenPosition accountId="U1234567" acctAlias="mine" currency="NZD" fxRateToBase="1" assetCategory="STK" symbol="FNZ"
  description="SMART NZ TOP 50 ETF" conid="12340042" listingExchange="NZX" reportDate="2026-12-18"
  position="300" markPrice="6.55" positionValue="1965" costBasisPrice="6.1" fifoPnlUnrealized="135"
  levelOfDetail="SUMMARY" />"#;

const TRADES: &str = r#"
<SymbolSummary symbol="VTI" currency="USD" quantity="0.5" levelOfDetail="SYMBOL_SUMMARY" />
<Trade accountId="U1234567" assetCategory="STK" currency="USD" symbol="VTI" description="VANGUARD TOTAL STOCK MKT ETF" conid="12340041"
  tradeDate="2026-12-10" settleDateTarget="2026-12-11" transactionID="7001" buySell="BUY" quantity="0.5"
  tradePrice="279.12345" netCash="-140.561725" ibCommission="-1.00001" ibCommissionCurrency="USD" taxes="0"
  levelOfDetail="EXECUTION" />
<Order symbol="VTI" currency="USD" quantity="0.5" levelOfDetail="ORDER" />
<Trade accountId="U1234567" assetCategory="STK" currency="NZD" symbol="FNZ" description="SMART NZ TOP 50 ETF" conid="12340042"
  tradeDate="20261112" settleDateTarget="" transactionID="7000" buySell="SELL" quantity="-20" tradePrice="6.4"
  netCash="126.5" ibCommission="-1.5" ibCommissionCurrency="" taxes="0" levelOfDetail="EXECUTION" />"#;

const CASH: &str = r#"
<CashReportCurrency accountId="U1234567" currency="BASE_SUMMARY" endingCash="595.0" endingSettledCash="595.0" />
<CashReportCurrency accountId="U1234567" currency="USD" endingCash="250.004" endingSettledCash="248.5" />
<CashReportCurrency accountId="U1234567" currency="NZD" endingCash="170" endingSettledCash="170" />"#;

const MOVEMENTS: &str = r#"
<CashTransaction accountId="U1234567" currency="USD" symbol="VTI" type="Dividends" amount="9.87" transactionID="8001"
  dateTime="2026-12-17;202000" settleDate="2026-12-17" reportDate="2026-12-17" levelOfDetail="DETAIL"
  description="VTI CASH DIVIDEND USD 0.79 PER SHARE" />
<CashTransaction accountId="U1234567" currency="USD" symbol="VTI" type="Dividends" amount="9.87" transactionID=""
  dateTime="2026-12-17" levelOfDetail="SUMMARY" />
<CashTransaction accountId="U1234567" currency="USD" symbol="VTI" type="Withholding Tax" amount="-1.48"
  transactionID="8002" dateTime="2026-12-17;202000" levelOfDetail="DETAIL" description="VTI TAX &lt;b&gt;" />"#;

const VALUES: &str = r#"
<EquitySummaryByReportDateInBase accountId="U1234567" currency="NZD" reportDate="2026-12-17" total="8590.129" />
<EquitySummaryByReportDateInBase accountId="U1234567" currency="NZD" reportDate="2026-12-18" total="8618.875" />"#;

fn statement(from: &str, sections: &str) -> String {
    format!(
        "<FlexStatement accountId=\"U1234567\" fromDate=\"{from}\" toDate=\"2026-12-18\" period=\"\">{sections}\
         </FlexStatement>"
    )
}

fn sections(positions: &str, trades: &str, cash: &str, movements: &str, values: &str) -> String {
    format!(
        "<OpenPositions>{positions}</OpenPositions><Trades>{trades}</Trades><CashReport>{cash}</CashReport>\
         <CashTransactions>{movements}</CashTransactions><EquitySummaryInBase>{values}</EquitySummaryInBase>"
    )
}

fn wrap(statements: &str) -> String {
    format!(
        "<FlexQueryResponse queryName=\"k\" type=\"AF\"><FlexStatements>{statements}</FlexStatements></FlexQueryResponse>"
    )
}

/// The whole report, as the tests start with it.
pub fn report() -> String {
    wrap(&statement("2025-12-19", &sections(POSITIONS, TRADES, CASH, MOVEMENTS, VALUES)))
}

fn refusal(code: &str) -> String {
    format!(
        "<FlexStatementResponse><Status>Fail</Status><ErrorCode>{code}</ErrorCode><ErrorMessage>no</ErrorMessage>\
         </FlexStatementResponse>"
    )
}

#[derive(Default)]
struct Script {
    /// What the next answers are, by path; once used up, the usual ones.
    next: Vec<(&'static str, u16, String)>,
    report: String,
    seen: Vec<(String, String)>,
}

pub struct Flex {
    url: String,
    token: String,
    script: Arc<Mutex<Script>>,
}

impl Flex {
    pub async fn start(token: &str) -> Flex {
        let script = Arc::new(Mutex::new(Script { report: report(), ..Script::default() }));
        let app = Router::new().fallback(answer).with_state(script.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Flex { url, token: token.into(), script }
    }

    fn then(&self, path: &'static str, status: u16, body: impl Into<String>) {
        self.script.lock().unwrap().next.push((path, status, body.into()));
    }

    pub fn gives(&self, report: String) {
        self.script.lock().unwrap().report = report;
    }

    fn seen(&self) -> Vec<(String, String)> {
        std::mem::take(&mut self.script.lock().unwrap().seen)
    }

    pub async fn sync(&self, world: &World, now: &str) -> Result<Report> {
        self.sync_within(world, now, Duration::from_secs(20)).await
    }

    async fn sync_within(&self, world: &World, now: &str, budget: Duration) -> Result<Report> {
        let token = FlexToken::new(&self.token).unwrap();
        let mut client = client::Client::for_tests(&self.url, token, PACE, budget, world.log.clone());
        FlexSync {
            conn: &world.conn,
            client: &mut client,
            settings: &world.settings,
            now: now.parse().unwrap(),
            log: world.log.clone(),
        }
        .run()
        .await
    }
}

async fn answer(State(script): State<Arc<Mutex<Script>>>, uri: Uri) -> impl IntoResponse {
    let mut script = script.lock().unwrap();
    script.seen.push((uri.path().into(), uri.query().unwrap_or_default().into()));
    if let Some(at) = script.next.iter().position(|(path, ..)| *path == uri.path()) {
        let (_, status, body) = script.next.remove(at);
        return (axum::http::StatusCode::from_u16(status).unwrap(), body);
    }
    let body = if uri.path() == "/SendRequest" { READY.to_owned() } else { script.report.clone() };
    (axum::http::StatusCode::OK, body)
}

const TOKEN: &str = "111122223333444455556666";

async fn world() -> (World, Flex) {
    let mut world = World::new().await;
    world.settings = Settings::parse(&format!("{}{SETTING}", fixtures::SETTINGS)).unwrap();
    (world, Flex::start(TOKEN).await)
}

fn ask(world: &World, question: Value, now: &str) -> Value {
    let conn = query::open_read_only(&world.folder.path().join("finance.db")).unwrap();
    let backups = world.folder.path().join("backups");
    let ctx = Ctx { conn: &conn, settings: &world.settings, now: now.parse().unwrap(), backups: &backups };
    query::answer(&ctx, &question).map(Value::Object).unwrap()
}

#[tokio::test]
async fn a_run_asks_for_a_year_then_fetches_the_report_and_later_runs_ask_for_less() {
    let (world, flex) = world().await;
    let report = flex.sync(&world, NOW).await.unwrap();
    assert_eq!(report.outcome, "ok");
    let counts = &report.counts;
    assert_eq!((counts.accounts, counts.holdings, counts.trades_new, counts.movements_new), (1, 2, 2, 2));
    // The address in IBKR's answer is not one of IBKR's, so it was not followed.
    assert_eq!(
        flex.seen(),
        [
            ("/SendRequest".into(), format!("t={TOKEN}&q=987654&v=3&p=365")),
            ("/GetStatement".into(), format!("t={TOKEN}&q=5550001&v=3")),
        ]
    );

    // The next day, from 10 days before the newest report (18 December, and it is the 20th in New Zealand).
    let report = flex.sync(&world, "2026-12-19T22:00:00Z").await.unwrap();
    assert_eq!((report.counts.trades_new, report.counts.trades_changed), (0, 0));
    assert_eq!((report.counts.movements_new, report.counts.movements_changed), (0, 0));
    assert!(flex.seen()[0].1.ends_with("&p=12"));
    // The same report again replaces its day, and adds nothing.
    assert_eq!(world.count("SELECT count(*) FROM holdings_snapshots"), 2);
    assert_eq!(world.count("SELECT count(*) FROM brokerage_cash"), 2);
    assert_eq!(world.count("SELECT count(*) FROM brokerage_values"), 2);
    assert_eq!(
        world.count("SELECT count(*) FROM sync_runs WHERE kind = 'ibkr' AND outcome = 'ok' AND requests = 2"),
        2
    );
}

#[tokio::test]
async fn the_holdings_question_shows_each_position_once_with_its_exact_price_and_the_cash() {
    let (world, flex) = world().await;
    flex.sync(&world, NOW).await.unwrap();
    let answer = ask(&world, json!({ "query": "holdings" }), NOW);
    assert_eq!(answer["stale"], false);
    let account = &answer["accounts"][0];
    assert_eq!((&account["name"], &account["day"]), (&json!("Interactive Brokers"), &json!("2026-12-18")));
    assert_eq!(account["holdings"].as_array().unwrap().len(), 2);
    let vti = &account["holdings"][0];
    assert_eq!(
        (&vti["quantity"], &vti["current_price"], &vti["average_price"], &vti["market_value"], &vti["unrealized_pnl"]),
        (&json!("12.5"), &json!("285.1234"), &json!("210.505050505"), &json!("3564.04"), &json!("932.73"))
    );
    assert_eq!(account["holdings"][1]["average_price"], "6.10");
    assert_eq!(
        account["cash"],
        json!([
            { "currency": "nzd", "amount": "170.00", "settled": "170.00" },
            { "currency": "usd", "amount": "250.00", "settled": "248.50" },
        ])
    );
    assert_eq!(
        account["account_value"],
        json!([
            { "date": "2026-12-17", "value": "8590.13", "currency": "nzd" },
            { "date": "2026-12-18", "value": "8618.88", "currency": "nzd" },
        ])
    );
    let trade = &account["trades"][0];
    assert_eq!(
        (&trade["type"], &trade["price"], &trade["total_amount"], &trade["fees"], &trade["settlement_date"]),
        (&json!("buy"), &json!("279.12345"), &json!("-140.56"), &json!("-1.00"), &json!("2026-12-11"))
    );
    let sold = &account["trades"][1];
    assert_eq!(
        (&sold["date"], &sold["type"], &sold["quantity"], &sold["fees_currency"], &sold["settlement_date"]),
        (&json!("2026-11-12"), &json!("sell"), &json!("20"), &json!("nzd"), &json!(null))
    );
    let movements: Vec<(&str, &str)> = account["cash_movements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (row["type"].as_str().unwrap(), row["amount"].as_str().unwrap()))
        .collect();
    assert_eq!(movements, [("Withholding Tax", "-1.48"), ("Dividends", "9.87")]);
    // The account number is nowhere in the database.
    let dump = world.count(
        "SELECT count(*) FROM holdings_snapshots WHERE raw_json LIKE '%U1234567%' OR account_id LIKE '%1234567%'",
    );
    assert_eq!(dump, 0);
}

/// The whole report, with two more holdings in USD: one with no known gain, and one with no value either.
pub fn report_with_unknowns() -> String {
    let more = |id: &str, symbol: &str, value: &str| {
        format!(
            "<OpenPosition currency=\"USD\" assetCategory=\"STK\" symbol=\"{symbol}\" conid=\"{id}\" \
             reportDate=\"2026-12-18\" position=\"10\" markPrice=\"\" positionValue=\"{value}\" costBasisPrice=\"\" \
             fifoPnlUnrealized=\"\" levelOfDetail=\"SUMMARY\" />"
        )
    };
    let positions = format!("{POSITIONS}{}{}", more("1", "MOVED", "100"), more("2", "HALTED", ""));
    wrap(&statement("2025-12-19", &sections(&positions, TRADES, CASH, MOVEMENTS, VALUES)))
}

#[tokio::test]
async fn a_total_says_how_many_holdings_it_lacks_and_an_unknown_amount_is_not_zero() {
    let (world, flex) = world().await;
    flex.gives(report_with_unknowns());
    flex.sync(&world, NOW).await.unwrap();
    let account = &ask(&world, json!({ "query": "holdings" }), NOW)["accounts"][0];
    assert_eq!(
        account["totals"],
        json!([
            { "currency": "nzd", "market_value": "1965.00", "holdings_without_value": 0,
              "unrealized_pnl": "135.00", "holdings_without_pnl": 0 },
            { "currency": "usd", "market_value": "3664.04", "holdings_without_value": 1,
              "unrealized_pnl": "932.73", "holdings_without_pnl": 2 },
        ])
    );
    let history = account["history"].as_array().unwrap();
    let lacking: Vec<&Value> = history.iter().map(|point| &point["holdings_without_value"]).collect();
    assert_eq!(lacking, [&json!(0), &json!(1)]);

    // The only holding in a currency: its total is not known, rather than 0.
    let alone = report().replace("fifoPnlUnrealized=\"135\"", "fifoPnlUnrealized=\"\"");
    flex.gives(alone);
    flex.sync(&world, NOW).await.unwrap();
    let total = &ask(&world, json!({ "query": "holdings" }), NOW)["accounts"][0]["totals"][0];
    assert_eq!((&total["market_value"], &total["unrealized_pnl"]), (&json!("1965.00"), &json!(null)));
}

#[tokio::test]
async fn the_bank_runs_and_the_ibkr_run_leave_each_others_accounts_alone() {
    let (mut world, flex) = world().await;
    flex.sync(&world, NOW).await.unwrap();
    assert_eq!(world.sync(RunKind::Regular).await.unwrap().counts.accounts, 5);
    let included = "SELECT count(*) FROM accounts WHERE included = 1 AND source = ";
    assert_eq!((world.count(&format!("{included}'ibkr'")), world.count(&format!("{included}'redbark'"))), (1, 5));
    flex.sync(&world, NOW).await.unwrap();
    assert_eq!((world.count(&format!("{included}'ibkr'")), world.count(&format!("{included}'redbark'"))), (1, 5));
    // The accounts answer is dated by the bank runs, and the holdings answer by the IBKR run.
    assert_eq!(ask(&world, json!({ "query": "accounts" }), NOW)["accounts"].as_array().unwrap().len(), 6);

    // Another query, or none: at once no answer has the account, whether or not a run works after that.
    let shown = |world: &World| ask(world, json!({ "query": "holdings" }), NOW)["accounts"].as_array().unwrap().len();
    assert_eq!(shown(&world), 1);
    let kept = world.settings;
    world.settings =
        Settings::parse(&format!("{}{}", fixtures::SETTINGS, SETTING.replace("987654", "987655"))).unwrap();
    assert_eq!(shown(&world), 0);
    world.settings = kept;
    assert_eq!(shown(&world), 1);
    // Taken out of the settings: the next bank run leaves it out, and its rows stay.
    world.settings = Settings::parse(fixtures::SETTINGS).unwrap();
    assert_eq!(shown(&world), 0);
    world.sync(RunKind::Regular).await.unwrap();
    assert_eq!(world.count(&format!("{included}'ibkr'")), 0);
    assert_eq!(world.count("SELECT count(*) FROM holdings_snapshots"), 2);
}

#[tokio::test]
async fn an_answer_with_both_brokerages_is_as_old_as_the_older_one() {
    let (mut world, flex) = world().await;
    let both = format!("{}{}{SETTING}", fixtures::SETTINGS, fixtures::BROKERAGE_SETTING);
    world.settings = Settings::parse(&both).unwrap();
    world.sync(RunKind::Regular).await.unwrap();
    flex.sync(&world, NOW).await.unwrap();
    let answer = ask(&world, json!({ "query": "holdings" }), NOW);
    assert_eq!((&answer["as_of"], &answer["stale"]), (&json!(null), &json!(true)));
    world.sync_at(RunKind::Holdings, "2026-12-16T22:00:00Z").await.unwrap();
    let answer = ask(&world, json!({ "query": "holdings" }), NOW);
    assert!(answer["as_of"].as_str().unwrap().starts_with("2026-12-16"), "{answer}");
    assert_eq!(answer["accounts"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn a_report_that_is_not_ready_is_waited_for_and_a_refused_token_is_not() {
    let (world, flex) = world().await;
    flex.then("/SendRequest", 503, "");
    flex.then("/SendRequest", 200, refusal("1018"));
    for _ in 0..8 {
        flex.then("/GetStatement", 200, refusal("1019"));
    }
    flex.sync(&world, NOW).await.unwrap();
    assert_eq!(flex.seen().len(), 3 + 9);

    for (code, kind, exit) in [("1012", Kind::Auth, 77), ("1015", Kind::Auth, 77), ("1014", Kind::Setup, 78)] {
        flex.then("/SendRequest", 200, refusal(code));
        let failure = flex.sync(&world, NOW).await.unwrap_err();
        assert_eq!((failure.kind, failure.exit_code()), (kind, exit));
        assert_eq!(failure.code, format!("ibkr_{code}"));
        assert_eq!(flex.seen().len(), 1);
    }
    // Five faults in a row end it, and so does the deadline.
    for _ in 0..5 {
        flex.then("/SendRequest", 500, "");
    }
    assert_eq!(flex.sync(&world, NOW).await.unwrap_err().code, "ibkr_http");
    assert_eq!(flex.seen().len(), 5);
    for _ in 0..100 {
        flex.then("/GetStatement", 200, refusal("1019"));
    }
    let failure = flex.sync_within(&world, NOW, Duration::from_millis(200)).await.unwrap_err();
    assert!(["ibkr_1019", "deadline"].contains(&failure.code.as_str()), "{failure}");
    // What was saved before is still there.
    assert_eq!(world.count("SELECT count(*) FROM holdings_snapshots"), 2);
}

#[tokio::test]
async fn a_request_ends_with_the_run_and_none_starts_after_it() {
    // It takes connections and never answers.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", silent.local_addr().unwrap());
    let pace = crate::redbark::Pace { timeout: Duration::from_secs(60), ..PACE };
    for (budget, code) in [(300, "timeout"), (0, "deadline")] {
        let token = FlexToken::new(TOKEN).unwrap();
        let budget = Duration::from_millis(budget);
        let mut client = client::Client::for_tests(&url, token, pace, budget, Default::default());
        let started = tokio::time::Instant::now();
        assert_eq!(client.report("123456", 365).await.unwrap_err().code, code);
        assert!(started.elapsed() < Duration::from_secs(20));
    }
}

#[tokio::test]
async fn a_query_that_would_give_wrong_numbers_is_refused_and_nothing_is_saved() {
    let (world, flex) = world().await;
    let day = |positions, trades, cash, movements, values| {
        wrap(&statement("2025-12-19", &sections(positions, trades, cash, movements, values)))
    };
    let lots = POSITIONS.replace("SUMMARY", "LOT");
    let split = POSITIONS.replacen("reportDate=\"2026-12-18\"", "reportDate=\"2026-12-17\"", 1);
    let twice = format!("{POSITIONS}{POSITIONS}");
    let us_dates = TRADES.replace("2026-12-10", "12/10/2026");
    let unticked = POSITIONS.replace("costBasisPrice", "somethingElse");
    let odd = POSITIONS.replace("3564.0425", "SECRET");
    let one = statement("2025-12-19", &sections(POSITIONS, TRADES, CASH, MOVEMENTS, VALUES));
    let refused = [
        (wrap(&statement("2025-12-19", "<OpenPositions/><Trades/>")), "Cash Report, Cash Transactions, Net Asset"),
        (wrap(""), "no statement"),
        (wrap(&format!("{one}{one}")), "Breakout by Day"),
        (wrap(&format!("{one}{}", one.replace("U1234567", "U7654321"))), "more than one account"),
        (day(&lots, TRADES, CASH, MOVEMENTS, VALUES), "tick Summary"),
        (day(&split, TRADES, CASH, MOVEMENTS, VALUES), "Breakout by Day"),
        (day(&twice, TRADES, CASH, MOVEMENTS, VALUES), "a position twice"),
        (day(&unticked, TRADES, CASH, MOVEMENTS, VALUES), "lacks the field costBasisPrice"),
        (day(&odd, TRADES, CASH, MOVEMENTS, VALUES), "positionValue in IBKR's Open Positions"),
        (day(POSITIONS, "<Order levelOfDetail=\"ORDER\"/>", CASH, MOVEMENTS, VALUES), "tick Executions"),
        (day(POSITIONS, &us_dates, CASH, MOVEMENTS, VALUES), "yyyy-MM-dd"),
        (day(POSITIONS, TRADES, "<CashReportCurrency currency=\"BASE_SUMMARY\"/>", MOVEMENTS, VALUES), "by currency"),
        (day(POSITIONS, TRADES, CASH, "<CashTransaction levelOfDetail=\"SUMMARY\"/>", VALUES), "tick Detail"),
        ("<html>SECRET</html>".into(), "not a Flex report"),
        (report().replace("reportDate=\"2026-12-18\"", "reportDate=\"2026-12-28\""), "do not fit together"),
        (report().replace("fromDate=\"2025-12-19\"", "fromDate=\"2026-12-19\""), "do not fit together"),
        (report().replace("2026-12-18", "2026-12-28"), "in the future"),
        (report().replace("<OpenPositions>", "<OpenPositions/><OpenPositions>"), "a section twice"),
        (report().replacen(" ibCommissionCurrency=\"USD\"", "", 1), "lacks the field ibCommissionCurrency"),
        (
            report().replacen(" assetCategory=\"STK\" currency=\"USD\" symbol", " currency=\"USD\" symbol", 1),
            "lacks the field assetCategory",
        ),
        (report().replace("<OpenPosition ", "<Position "), "Open Positions has rows of a kind"),
        (day(POSITIONS, TRADES, &CASH.replace("NZD", "NZDD"), MOVEMENTS, VALUES), "currency in IBKR's Cash Report"),
        (
            day(POSITIONS, TRADES, CASH, &MOVEMENTS.replacen("\"DETAIL\"", "\"DETAILL\"", 1), VALUES),
            "levelOfDetail in IBKR's Cash Transactions",
        ),
        (
            day(POSITIONS, &TRADES.replacen("\"EXECUTION\"", "\"EXECUTE\"", 1), CASH, MOVEMENTS, VALUES),
            "levelOfDetail in IBKR's Trades",
        ),
        (
            day(
                POSITIONS,
                &TRADES.replacen("netCash=\"-140.561725\"", "netCash=\"\" proceeds=\"-139.56\"", 1),
                CASH,
                MOVEMENTS,
                VALUES,
            ),
            "netCash in IBKR's Trades",
        ),
        (report().replace("tradeDate=\"2026-12-10\"", "tradeDate=\"2026-12-28\""), "do not fit together"),
        (report().replace("reportDate=\"2026-12-17\"", "reportDate=\"2026-12-28\""), "do not fit together"),
        (
            report().replacen("<CashTransaction accountId=\"U1234567\"", "<CashTransaction accountId=\"U7\"", 1),
            "another account",
        ),
        ("SECRET,1,2".into(), "set the format to XML"),
    ];
    for (report, why) in refused {
        flex.gives(report);
        let said = flex.sync(&world, NOW).await.unwrap_err().to_string();
        assert!(said.contains(why) && !said.contains("SECRET"), "{why}: {said}");
    }
    for table in [
        "accounts",
        "holdings_snapshots",
        "holdings_reads",
        "trades",
        "brokerage_reports",
        "brokerage_cash",
        "cash_movements",
    ] {
        assert_eq!(world.count(&format!("SELECT count(*) FROM {table}")), 0, "{table}");
    }
}

#[tokio::test]
async fn an_account_that_holds_nothing_is_read_as_empty() {
    let (world, flex) = world().await;
    flex.gives(wrap(&statement("2025-12-19", &sections("", "", CASH, "", VALUES))));
    let report = flex.sync(&world, NOW).await.unwrap();
    assert_eq!((report.counts.holdings, report.counts.trades_new), (0, 0));
    let account = &ask(&world, json!({ "query": "holdings" }), NOW)["accounts"][0];
    assert_eq!((&account["day"], &account["holdings"]), (&json!("2026-12-18"), &json!([])));
}

#[tokio::test]
async fn a_query_moved_to_another_account_reads_a_year_of_it_and_drops_the_first() {
    let (world, flex) = world().await;
    flex.sync(&world, NOW).await.unwrap();
    flex.seen();
    let other = report().replace("U1234567", "U7654321").replace("transactionID=\"", "transactionID=\"9");
    flex.gives(other.replace("fromDate=\"2025-12-19\"", "fromDate=\"2026-12-08\""));
    flex.sync(&world, NOW).await.unwrap();
    let asked: Vec<String> =
        flex.seen().into_iter().filter(|(path, _)| path == "/SendRequest").map(|seen| seen.1).collect();
    assert_eq!(asked.len(), 2);
    assert!(asked[1].ends_with("&p=365"), "{asked:?}");
    assert_eq!(world.count("SELECT count(*) FROM accounts WHERE source = 'ibkr'"), 2);
    assert_eq!(world.count("SELECT count(*) FROM accounts WHERE source = 'ibkr' AND included = 1"), 1);
}

#[tokio::test]
async fn a_query_moved_back_to_the_first_account_reads_what_was_missed_meanwhile() {
    let (world, flex) = world().await;
    let asked = || -> Vec<String> {
        let sent = flex.seen().into_iter().filter(|(path, _)| path == "/SendRequest");
        sent.map(|(_, query)| query.rsplit_once("p=").unwrap().1.to_owned()).collect()
    };
    let first = |from: &str, to: &str| {
        let whole = report().replace("fromDate=\"2025-12-19\"", &format!("fromDate=\"{from}\""));
        whole.replace("toDate=\"2026-12-18\"", &format!("toDate=\"{to}\"")).replace("2026-12-18", to)
    };
    let second =
        |report: String| report.replace("U1234567", "U7654321").replace("transactionID=\"", "transactionID=\"9");
    flex.sync(&world, NOW).await.unwrap();
    flex.gives(second(first("2026-03-19", "2027-03-18")));
    flex.sync(&world, "2027-03-18T22:00:00Z").await.unwrap();
    asked();
    // Back to the first, last read on 18 December: 92 days before 20 March, and 10 more.
    flex.then("/GetStatement", 200, first("2027-03-08", "2027-03-19"));
    flex.gives(first("2026-12-08", "2027-03-19"));
    flex.sync(&world, "2027-03-19T22:00:00Z").await.unwrap();
    assert_eq!(asked(), ["12", "102"]);
    // A report that covers enough already, as IBKR gave the query's own period, is not asked for twice.
    flex.gives(second(first("2026-03-22", "2027-03-21")));
    flex.sync(&world, "2027-03-21T22:00:00Z").await.unwrap();
    assert_eq!(asked().len(), 1);
}

#[tokio::test]
async fn a_report_that_would_leave_a_gap_is_refused_until_the_query_is_put_right() {
    let (world, flex) = world().await;
    flex.sync(&world, NOW).await.unwrap();
    let now = "2027-03-19T22:00:00Z";
    let from = |day: &str| {
        let report = report().replace("fromDate=\"2025-12-19\"", &format!("fromDate=\"{day}\""));
        report.replace("toDate=\"2026-12-18\"", "toDate=\"2027-03-19\"").replace("2026-12-18", "2027-03-19")
    };
    for _ in 0..2 {
        flex.gives(from("2027-03-08"));
        let failure = flex.sync(&world, now).await.unwrap_err();
        assert!(failure.kind == Kind::Setup && failure.to_string().contains("Last 365 Calendar Days"), "{failure}");
        // Nothing was saved, so the next run still asks for all of it.
        assert!(flex.seen().iter().any(|(_, query)| query.ends_with("&p=102")));
        assert_eq!(world.count("SELECT count(*) FROM holdings_reads"), 1);
    }
    flex.gives(from("2026-12-09"));
    flex.sync(&world, now).await.unwrap();
    // After more than a year away, a year is all that IBKR gives.
    let later = from("2028-01-01").replace("2027-03-19", "2028-12-29");
    flex.gives(later);
    flex.sync(&world, "2028-12-29T22:00:00Z").await.unwrap();
    assert_eq!(world.count("SELECT count(*) FROM holdings_reads"), 3);
}

#[tokio::test]
async fn an_account_put_back_in_the_settings_is_not_fresh_before_it_is_read_again() {
    let (mut world, flex) = world().await;
    flex.sync(&world, NOW).await.unwrap();
    let with = std::mem::replace(&mut world.settings, Settings::parse(fixtures::SETTINGS).unwrap());
    world.sync(RunKind::Regular).await.unwrap();
    world.settings = with;
    let answer = ask(&world, json!({ "query": "holdings" }), NOW);
    assert_eq!((&answer["as_of"], &answer["stale"]), (&json!(null), &json!(true)));
    flex.sync(&world, NOW).await.unwrap();
    assert_eq!(ask(&world, json!({ "query": "holdings" }), NOW)["stale"], false);
}

#[tokio::test]
async fn a_few_days_missing_at_the_most_that_ibkr_gives_are_a_gap_too() {
    let (world, flex) = world().await;
    flex.sync(&world, NOW).await.unwrap();
    let given = |from: &str, to: &str| {
        let report = report().replace("fromDate=\"2025-12-19\"", &format!("fromDate=\"{from}\""));
        report.replace("2026-12-18", to)
    };
    // 358 and 359 of 365 days, but 19 to 24 December could still be had. On the second day, 19 December is the first
    // that IBKR still gives.
    for (now, to) in [("2027-12-17T22:00:00Z", "2027-12-17"), ("2027-12-18T22:00:00Z", "2027-12-18")] {
        flex.gives(given("2026-12-25", to));
        let failure = flex.sync(&world, now).await.unwrap_err();
        assert!(failure.to_string().contains("starts after the last one ended"), "{to}: {failure}");
    }
    flex.gives(given("2026-12-19", "2027-12-18"));
    flex.sync(&world, "2027-12-18T22:00:00Z").await.unwrap();
}

#[tokio::test]
async fn another_query_in_the_settings_is_not_answered_with_the_account_of_the_one_before() {
    let (mut world, flex) = world().await;
    flex.sync(&world, NOW).await.unwrap();
    let other = SETTING.replace("987654", "123123").replace("Interactive Brokers", "Another");
    world.settings = Settings::parse(&format!("{}{other}", fixtures::SETTINGS)).unwrap();
    let holdings = |world: &World| ask(world, json!({ "query": "holdings" }), NOW);
    let unread = "the IBKR account has not been read yet";
    assert_eq!((&holdings(&world)["as_of"], &holdings(&world)["stale"]), (&json!(null), &json!(true)));
    assert!(ask(&world, json!({ "query": "health" }), NOW)["problems"].to_string().contains(unread));
    // The next bank run leaves the one before out.
    world.sync(RunKind::Regular).await.unwrap();
    assert_eq!((&holdings(&world)["accounts"], &holdings(&world)["stale"]), (&json!([]), &json!(true)));
    flex.sync(&world, NOW).await.unwrap();
    let answer = holdings(&world);
    assert_eq!((&answer["accounts"][0]["name"], &answer["stale"]), (&json!("Another"), &json!(false)));
}

#[tokio::test]
async fn the_base_currency_comes_from_each_day_or_the_account_and_is_never_guessed() {
    let (world, flex) = world().await;
    let with = |values: &str, more: &str| {
        let sections = sections(POSITIONS, TRADES, CASH, MOVEMENTS, values);
        wrap(&statement("2025-12-19", &format!("{sections}{more}")))
    };
    let unnamed = VALUES.replace("currency=\"NZD\" ", "");
    // One holding converts at exactly 1, but that is not proof.
    flex.gives(with(&unnamed, ""));
    let said = flex.sync(&world, NOW).await.unwrap_err();
    assert!(said.kind == Kind::Setup && said.to_string().contains("Account Information"), "{said}");
    flex.gives(with(&unnamed, "<AccountInformation accountId=\"U1234567\" currency=\"NZD\" />"));
    flex.sync(&world, NOW).await.unwrap();
    let values = |answer: Value| answer["accounts"][0]["account_value"].clone();
    let shown = values(ask(&world, json!({ "query": "holdings" }), NOW));
    assert_eq!(shown[1], json!({ "date": "2026-12-18", "value": "8618.88", "currency": "nzd" }));
    // A base currency that changed: each day keeps its own, with its own decimals.
    flex.gives(with(&VALUES.replacen("NZD", "JPY", 1), ""));
    flex.sync(&world, NOW).await.unwrap();
    let shown = values(ask(&world, json!({ "query": "holdings" }), NOW));
    assert_eq!(shown[0], json!({ "date": "2026-12-17", "value": "8590", "currency": "jpy" }));
    assert_eq!(shown[1]["currency"], "nzd");
    assert_eq!(world.count("SELECT count(*) FROM accounts WHERE source = 'ibkr' AND currency = 'nzd'"), 1);
}

/// NZD 1,000 sold for USD.
fn conversion(id: &str, net: &str) -> String {
    format!(
        "<Trade currency=\"USD\" assetCategory=\"CASH\" symbol=\"NZD.USD\" tradeDate=\"2026-12-1{id}\" \
         transactionID=\"{id}\" buySell=\"SELL\" quantity=\"-1000\" tradePrice=\"0.58\" proceeds=\"580\" \
         netCash=\"{net}\" settleDateTarget=\"\" ibCommission=\"\" ibCommissionCurrency=\"\" levelOfDetail=\"EXECUTION\" />"
    )
}

/// The whole report, with a currency conversion as its only trade.
pub fn report_with_a_conversion() -> String {
    wrap(&statement("2025-12-19", &sections(POSITIONS, &conversion("1", "579"), CASH, MOVEMENTS, VALUES)))
}

#[tokio::test]
async fn a_currency_conversion_has_its_amount_and_may_have_no_commission() {
    let (world, flex) = world().await;
    // Without the proceeds its amount is not known, and 0 would be wrong.
    for (proceeds, why) in [("", "lacks the field proceeds"), ("proceeds=\"\"", "the field proceeds in")] {
        let trade = conversion("1", "0").replace("proceeds=\"580\"", proceeds);
        flex.gives(wrap(&statement("2025-12-19", &sections(POSITIONS, &trade, CASH, MOVEMENTS, VALUES))));
        let said = flex.sync(&world, NOW).await.unwrap_err().to_string();
        assert!(said.contains(why), "{said}");
    }
    let trades = [("1", "0E-5"), ("2", ""), ("3", "579"), ("4", "0.004")].map(|(id, net)| conversion(id, net)).concat();
    flex.gives(wrap(&statement("2025-12-19", &sections(POSITIONS, &trades, CASH, MOVEMENTS, VALUES))));
    flex.sync(&world, NOW).await.unwrap();
    let answer = ask(&world, json!({ "query": "holdings" }), NOW);
    let shown: Vec<(&str, &str)> = answer["accounts"][0]["trades"]
        .as_array()
        .unwrap()
        .iter()
        .map(|trade| (trade["total_amount"].as_str().unwrap(), trade["fees"].as_str().unwrap()))
        .collect();
    assert_eq!(shown, [("0.00", "0.00"), ("579.00", "0.00"), ("580.00", "0.00"), ("580.00", "0.00")]);
}

#[tokio::test]
async fn an_older_report_does_not_undo_a_newer_one() {
    let (world, flex) = world().await;
    // Both have the positions of the 18th. Only the day each ends on tells them apart.
    let until_19 = |report: String| report.replace("toDate=\"2026-12-18\"", "toDate=\"2026-12-19\"");
    let corrected =
        report().replace("amount=\"9.87\" transactionID=\"8001\"", "amount=\"9.99\" transactionID=\"8001\"");
    flex.gives(until_19(corrected));
    flex.sync(&world, NOW).await.unwrap();
    flex.gives(report());
    assert_eq!(flex.sync(&world, NOW).await.unwrap_err().code, "older_report");
    let amount = "SELECT count(*) FROM cash_movements WHERE id = 'ibkr_8001' AND amount = 999";
    assert_eq!(world.count(amount), 1);
    // One that ends on the same day can correct it.
    flex.gives(until_19(report()));
    flex.sync(&world, NOW).await.unwrap();
    assert_eq!(world.count(amount), 0);
}

#[tokio::test]
async fn cash_and_the_age_of_a_report_go_by_the_day_it_ends_not_by_its_positions() {
    let (world, flex) = world().await;
    flex.sync(&world, NOW).await.unwrap();
    // A deposit on the 19th, in a report whose positions are still those of the 18th.
    let next = |cash: &str| {
        let report = wrap(&statement("2025-12-19", &sections(POSITIONS, TRADES, cash, MOVEMENTS, VALUES)));
        report.replace("toDate=\"2026-12-18\"", "toDate=\"2026-12-19\"")
    };
    flex.gives(next(&CASH.replace("250.004", "900")));
    let later = "2026-12-24T22:00:00Z";
    flex.sync(&world, later).await.unwrap();
    let on = |to: &str| {
        let answer = ask(&world, json!({ "query": "holdings", "from": "2026-12-01", "to": to }), later);
        let account = &answer["accounts"][0];
        (account["day"].clone(), account["cash_day"].clone(), account["cash"][1]["amount"].clone())
    };
    assert_eq!(on("2026-12-18"), (json!("2026-12-18"), json!("2026-12-18"), json!("250.00")));
    assert_eq!(on("2026-12-19"), (json!("2026-12-18"), json!("2026-12-19"), json!("900.00")));
    assert_eq!(on("2026-12-17"), (json!(null), json!(null), json!(null)));

    // On the 25th in New Zealand the report is 6 days old, and its positions 7.
    assert_eq!(ask(&world, json!({ "query": "holdings" }), later)["stale"], false);
    let health = ask(&world, json!({ "query": "health" }), later)["problems"].to_string();
    assert!(!health.contains("the newest report"), "{health}");
    let after = "2026-12-25T22:00:00Z";
    assert_eq!(ask(&world, json!({ "query": "holdings" }), after)["stale"], true);
    let health = ask(&world, json!({ "query": "health" }), after)["problems"].to_string();
    assert!(health.contains("the newest report of Interactive Brokers is from 2026-12-19"), "{health}");

    // Without any cash now, the cash of the day before is not shown in its place.
    flex.gives(next(""));
    flex.sync(&world, later).await.unwrap();
    assert_eq!(on("2026-12-19"), (json!("2026-12-18"), json!("2026-12-19"), json!(null)));
}

#[tokio::test]
async fn a_brokerage_moved_from_redbark_to_ibkr_is_shown_once_before_redbark_is_read_again() {
    let (mut world, flex) = world().await;
    let shown = |world: &World| -> Vec<String> {
        let answer = ask(world, json!({ "query": "holdings" }), NOW);
        let accounts = answer["accounts"].as_array().unwrap();
        accounts.iter().map(|account| account["name"].as_str().unwrap().to_owned()).collect()
    };
    let with = std::mem::replace(
        &mut world.settings,
        Settings::parse(&format!("{}{}", fixtures::SETTINGS, fixtures::BROKERAGE_SETTING)).unwrap(),
    );
    world.sync(RunKind::Holdings).await.unwrap();
    assert_eq!(shown(&world).len(), 1);
    let redbark = shown(&world);

    world.settings = with;
    flex.sync(&world, NOW).await.unwrap();
    assert_eq!(shown(&world), ["Interactive Brokers"]);
    // Both, when the settings have both.
    world.settings =
        Settings::parse(&format!("{}{}{SETTING}", fixtures::SETTINGS, fixtures::BROKERAGE_SETTING)).unwrap();
    assert_eq!(shown(&world).len(), 2);
    assert!(shown(&world).contains(&redbark[0]));
}

#[tokio::test]
async fn an_answer_never_mixes_two_reports() {
    let (world, flex) = world().await;
    flex.sync(&world, NOW).await.unwrap();
    let backups = world.folder.path().join("backups");
    let open = || query::open_read_only(&world.folder.path().join("finance.db")).unwrap();
    let cash = |conn: &Connection| {
        let ctx = Ctx { conn, settings: &world.settings, now: NOW.parse().unwrap(), backups: &backups };
        let answer = query::answer(&ctx, &json!({ "query": "holdings" })).unwrap();
        answer["accounts"][0]["cash"][1]["amount"].clone()
    };
    // A run that ends after an answer was begun does not change what the rest of it reads.
    let begun = open();
    flex.gives(report().replace("250.004", "900"));
    flex.sync(&world, NOW).await.unwrap();
    assert_eq!((cash(&begun), cash(&open())), (json!("250.00"), json!("900.00")));
}

#[tokio::test]
async fn a_newer_report_with_older_positions_does_not_make_the_saved_ones_look_fresh() {
    let (world, flex) = world().await;
    flex.sync(&world, NOW).await.unwrap();
    let older = POSITIONS.replace("2026-12-18", "2026-12-17");
    let report = wrap(&statement("2025-12-19", &sections(&older, TRADES, CASH, MOVEMENTS, VALUES)));
    flex.gives(report.replace("toDate=\"2026-12-18\"", "toDate=\"2026-12-21\""));
    let later = "2026-12-21T22:00:00Z";
    assert_eq!(flex.sync(&world, later).await.unwrap_err().code, "older_report");
    let answer = ask(&world, json!({ "query": "holdings" }), later);
    assert_eq!((&answer["stale"], &answer["accounts"][0]["cash_day"]), (&json!(true), &json!("2026-12-18")));
    let health = ask(&world, json!({ "query": "health" }), later);
    let accounts = health["accounts"].as_array().unwrap();
    let account = accounts.iter().find(|account| account["name"] == "Interactive Brokers").unwrap();
    assert_eq!((&account["holdings_day"], &account["stale"]), (&json!("2026-12-18"), &json!(true)));
}

#[tokio::test]
async fn an_old_report_or_none_at_all_is_never_called_fresh() {
    let (mut world, flex) = world().await;
    // A brokerage at Redbark that is fresh does not hide that the one at IBKR was never read.
    let both = format!("{}{}{SETTING}", fixtures::SETTINGS, fixtures::BROKERAGE_SETTING);
    world.settings = Settings::parse(&both).unwrap();
    world.sync(RunKind::Holdings).await.unwrap();
    let answer = ask(&world, json!({ "query": "holdings" }), NOW);
    assert_eq!((&answer["as_of"], &answer["stale"]), (&json!(null), &json!(true)));
    world.settings = Settings::parse(&format!("{}{SETTING}", fixtures::SETTINGS)).unwrap();
    world.sync(RunKind::Regular).await.unwrap();

    // The same report of 18 December, fetched again on the 24th and on the 25th in New Zealand.
    for (now, stale) in [("2026-12-23T22:00:00Z", false), ("2026-12-24T22:00:00Z", true)] {
        flex.sync(&world, now).await.unwrap();
        assert_eq!(ask(&world, json!({ "query": "holdings" }), now)["stale"], stale, "{now}");
        let health = ask(&world, json!({ "query": "health" }), now);
        let accounts = health["accounts"].as_array().unwrap();
        let account = accounts.iter().find(|account| account["name"] == "Interactive Brokers").unwrap();
        assert_eq!(account["stale"], stale, "{now}");
    }
}

#[tokio::test]
async fn health_watches_the_ibkr_run_its_report_and_its_token() {
    let (mut world, flex) = world().await;
    let problems = |world: &World, now: &str| ask(world, json!({ "query": "health" }), now)["problems"].to_string();
    world.sync(RunKind::Regular).await.unwrap();
    assert!(problems(&world, NOW).contains("the IBKR account has not been read yet"));
    flex.sync(&world, NOW).await.unwrap();
    let answer = ask(&world, json!({ "query": "health" }), NOW);
    assert_eq!(answer["problems"], json!(["there is no backup"]));
    assert!(answer["last_good_sync"]["ibkr"].is_string());
    assert_eq!(answer["ibkr_token_expires_on"], "2027-12-01");

    // A failure still shows after a bank sync that worked, and once.
    flex.then("/SendRequest", 200, refusal("1012"));
    flex.sync(&world, NOW).await.unwrap_err();
    assert_eq!(problems(&world, NOW).matches("ibkr_1012").count(), 1);
    world.sync(RunKind::Regular).await.unwrap();
    assert_eq!(problems(&world, NOW).matches("ibkr_1012").count(), 1);

    // IBKR answers, but with the same old report.
    let later = "2026-12-24T22:00:00Z";
    flex.sync(&world, later).await.unwrap();
    assert!(problems(&world, later).contains("the newest report of Interactive Brokers is from 2026-12-18"));

    let soon = SETTING.replace("2027-12-01", "2026-12-29");
    world.settings = Settings::parse(&format!("{}{soon}", fixtures::SETTINGS)).unwrap();
    assert!(problems(&world, NOW).contains("the IBKR token expires on 2026-12-29, in 10 days"));
}

#[tokio::test]
async fn neither_the_token_nor_the_account_reaches_the_log_an_error_or_the_database() {
    let (world, flex) = world().await;
    let mut said = Vec::new();
    let mut keep = |failure: Failure| said.extend([failure.to_string(), format!("{failure:?}")]);
    flex.sync(&world, NOW).await.unwrap();
    // The fake says the token back in every way it can.
    flex.then("/SendRequest", 403, TOKEN);
    keep(flex.sync(&world, NOW).await.unwrap_err());
    flex.then("/SendRequest", 200, refusal(TOKEN));
    keep(flex.sync(&world, NOW).await.unwrap_err());
    flex.then("/GetStatement", 200, format!("<{TOKEN}"));
    keep(flex.sync(&world, NOW).await.unwrap_err());
    flex.then("/GetStatement", 200, report().replace("3564.0425", TOKEN));
    keep(flex.sync(&world, NOW).await.unwrap_err());
    // In places that would be saved, and shown.
    let kept = world.count("SELECT count(*) FROM cash_movements");
    for (from, to) in [
        ("VTI CASH DIVIDEND", format!("ref {TOKEN}.")),
        ("queryName=\"k\"", format!("queryName=\"{TOKEN}\"")),
        ("levelOfDetail=\"DETAIL\"", format!("levelOfDetail=\"DETAIL\" x{TOKEN}=\"1\"")),
        ("VTI TAX", format!("&#{};{}", u32::from(TOKEN.as_bytes()[0]), &TOKEN[1..])),
    ] {
        flex.gives(report().replace(from, &to));
        let failure = flex.sync(&world, NOW).await.unwrap_err();
        assert!(failure.to_string().contains("has the token in it"), "{failure}");
        keep(failure);
    }
    assert_eq!(world.count("SELECT count(*) FROM cash_movements"), kept);
    // No answer at all: reqwest's own error names the whole URL.
    let gone = Flex { url: "http://127.0.0.1:1".into(), token: TOKEN.into(), script: Arc::default() };
    keep(gone.sync(&world, NOW).await.unwrap_err());

    let log = world.log.lines().join("\n");
    assert!(log.contains("sync ibkr: ok") && log.contains("a report from 2025-12-19 to 2026-12-18"), "{log}");
    for secret in ["U1234567", "Interactive Brokers", "VTI", "3564", "12.5", "8618", "9.87"] {
        assert!(!log.contains(secret), "{secret} is in the log: {log}");
    }
    said.push(log);
    for text in &said {
        assert!(!text.contains(TOKEN), "the token is in: {text}");
    }
    drop(world.conn);
    for file in std::fs::read_dir(world.folder.path()).unwrap() {
        let bytes = std::fs::read(file.unwrap().path()).unwrap();
        for secret in [TOKEN, "U1234567"] {
            assert!(!bytes.windows(secret.len()).any(|window| window == secret.as_bytes()), "{secret} is in a file");
        }
    }
}
