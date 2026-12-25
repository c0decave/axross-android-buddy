//! Reading the Play Store's details page (Fetch APK, src/fetchapk.rs): the
//! package named by a Play link, `uiautomator dump`'s XML as nodes, and a
//! verdict on what the screen shows - the free Install button to press,
//! or the state where nothing is pressed at all (a price, installed, an
//! update, not compatible, not in this country, a sign-in, an age or
//! parental check, a payment or permission sheet, the lock screen,
//! another app on top, a layout that is not known).
//!
//! No I/O here: text in, a verdict out. The buddy presses the one button
//! the verdict names - a clickable, enabled node whose whole label is
//! "Install" in one of 15 languages ([`LANGS`]) - and, after it, at most
//! one "Got it" / "Continue" style confirmation, only when it is the sole
//! such button on a screen that shows no price, payment, sign-in, age or
//! permission text. Everything else is "do not tap". A resource id
//! (`com.android.vending:id/right_button`) only breaks a tie between two
//! Install buttons: the store's primary button changes its label with the
//! state (Install, Open, Update, a price), so an id alone says nothing.
//!
//! The tables are the weak point and are meant to be: an unknown label is
//! "not recognised", never a guess - the buddy then asks the user to tap
//! Install on the phone themselves.

use buddy_device::cmd;

/// The Play Store's package.
pub const VENDING: &str = "com.android.vending";

/// The package a user named: a plain package name, or a Play link
/// (`https://play.google.com/store/apps/details?id=PKG`, `market://details?id=PKG`,
/// with or without the scheme).
pub fn parse_target(input: &str) -> Result<String, String> {
    let t = input.trim();
    if t.is_empty() {
        return Err("Enter a package name (com.example.app) or a Play Store link.".into());
    }
    if t.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("A package name or a link has no spaces.".into());
    }
    let id = if cmd::is_package(t) {
        t.to_owned()
    } else {
        let rest = t
            .strip_prefix("https://")
            .or_else(|| t.strip_prefix("http://"))
            .or_else(|| t.strip_prefix("market://"))
            .unwrap_or(t);
        let (host_path, query) = rest
            .split_once('?')
            .ok_or("This is neither a package name nor a Play Store link with ?id=…")?;
        let host_ok = host_path.starts_with("play.google.com/store/apps/details")
            || host_path.starts_with("market.android.com/details")
            || host_path.trim_end_matches('/') == "details";
        if !host_ok {
            return Err(
                "Only Google Play links are understood (play.google.com/store/apps/details?id=…)."
                    .into(),
            );
        }
        let query = query.split('#').next().unwrap_or("");
        query
            .split('&')
            .find_map(|kv| kv.strip_prefix("id="))
            .map(str::to_owned)
            .ok_or("The link has no id=… (the package name).")?
    };
    if !cmd::is_package(&id) {
        return Err(format!(
            "\"{}\" is not a package name (letters, digits, _ and dots, such as com.example.app).",
            id.chars().take(60).collect::<String>()
        ));
    }
    Ok(id)
}

/// One node of `uiautomator dump`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UiNode {
    pub text: String,
    pub desc: String,
    pub id: String,
    pub class: String,
    pub package: String,
    pub clickable: bool,
    pub enabled: bool,
    pub bounds: (i32, i32, i32, i32),
}

/// The most of a dump read (a phone's screen is some 100 KiB).
pub const MAX_DUMP: usize = 4 << 20;
const MAX_NODES: usize = 6000;

fn unescape(v: &str) -> String {
    if !v.contains('&') {
        return v.to_owned();
    }
    let mut out = String::with_capacity(v.len());
    let mut rest = v;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let Some(end) = tail.find(';').filter(|e| *e <= 10) else {
            out.push('&');
            rest = &tail[1..];
            continue;
        };
        let ent = &tail[1..end];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            e => e
                .strip_prefix("#x")
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| e.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match ch {
            Some(c) => out.push(c),
            None => out.push_str(&tail[..=end]),
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

fn parse_bounds(b: &str) -> Option<(i32, i32, i32, i32)> {
    let nums: Vec<i32> = b
        .split(|c: char| !(c.is_ascii_digit() || c == '-'))
        .filter(|p| !p.is_empty())
        .filter_map(|p| p.parse().ok())
        .collect();
    let [l, t, r, bt] = nums.as_slice() else {
        return None;
    };
    Some((*l, *t, *r, *bt))
}

/// The `<node …>` elements of a dump, in order. Attribute values are read
/// quote to quote (a `>` inside one is text), entities undone; a node
/// without readable bounds gets none (0,0,0,0). At most [`MAX_NODES`].
pub fn parse_dump(xml: &str) -> Vec<UiNode> {
    let xml = if xml.len() > MAX_DUMP {
        // (cut at a character boundary)
        let mut n = MAX_DUMP;
        while !xml.is_char_boundary(n) {
            n -= 1;
        }
        &xml[..n]
    } else {
        xml
    };
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(i) = xml[at..].find("<node") {
        let mut p = at + i + 5;
        let b = xml.as_bytes();
        // (the next byte must end the name: `<node ` and not `<nodes`)
        if !b.get(p).is_some_and(|c| c.is_ascii_whitespace()) {
            at = p;
            continue;
        }
        let mut n = UiNode {
            enabled: true,
            ..Default::default()
        };
        loop {
            while b.get(p).is_some_and(|c| c.is_ascii_whitespace()) {
                p += 1;
            }
            match b.get(p) {
                None => break,
                Some(b'>') => {
                    p += 1;
                    break;
                }
                Some(b'/') => {
                    p += 1;
                    continue;
                }
                _ => {}
            }
            let ks = p;
            while b
                .get(p)
                .is_some_and(|c| *c != b'=' && *c != b'>' && *c != b'/')
            {
                p += 1;
            }
            if b.get(p) != Some(&b'=') {
                continue;
            }
            let key = &xml[ks..p];
            p += 1;
            let Some(q) = b.get(p).copied().filter(|q| *q == b'"' || *q == b'\'') else {
                continue;
            };
            p += 1;
            let vs = p;
            while b.get(p).is_some_and(|c| *c != q) {
                p += 1;
            }
            let Some(val) = xml.get(vs..p) else { break };
            p += 1;
            match key.trim() {
                "text" => n.text = unescape(val),
                "content-desc" => n.desc = unescape(val),
                "resource-id" => n.id = unescape(val),
                "class" => n.class = unescape(val),
                "package" => n.package = unescape(val),
                "clickable" => n.clickable = val == "true",
                "enabled" => n.enabled = val != "false",
                "bounds" => n.bounds = parse_bounds(val).unwrap_or_default(),
                _ => {}
            }
        }
        out.push(n);
        at = p;
        if out.len() >= MAX_NODES {
            break;
        }
    }
    out
}

/// One language's words, as the store shows them (labels compared whole,
/// folded to lower case; `contains` phrases compared as parts of a short
/// text).
pub struct Lang {
    pub code: &'static str,
    pub install: &'static [&'static str],
    pub open: &'static [&'static str],
    pub uninstall: &'static [&'static str],
    pub update: &'static [&'static str],
    pub buy: &'static [&'static str],
    pub sign_in: &'static [&'static str],
    pub confirm: &'static [&'static str],
    pub incompatible: &'static [&'static str],
    pub unavailable: &'static [&'static str],
    pub age: &'static [&'static str],
    pub payment: &'static [&'static str],
    pub allow: &'static [&'static str],
}

macro_rules! lang {
    ($code:expr; $install:expr; $open:expr; $uninstall:expr; $update:expr; $buy:expr; $sign:expr; $confirm:expr; $incompat:expr; $unavail:expr; $age:expr; $pay:expr; $allow:expr) => {
        Lang {
            code: $code,
            install: &$install,
            open: &$open,
            uninstall: &$uninstall,
            update: &$update,
            buy: &$buy,
            sign_in: &$sign,
            confirm: &$confirm,
            incompatible: &$incompat,
            unavailable: &$unavail,
            age: &$age,
            payment: &$pay,
            allow: &$allow,
        }
    };
}

/// The 15 languages: en de es fr it pt nl pl sv nb ru tr ja ko zh.
pub static LANGS: &[Lang] = &[
    lang!("en"; ["install"]; ["open"]; ["uninstall"]; ["update"]; ["buy", "subscribe", "pre-register", "rent"];
        ["sign in", "log in", "add account"]; ["got it", "continue"];
        ["isn't compatible", "not compatible", "incompatible"]; ["not available in your country", "isn't available in your country", "item not found", "not available for your device"];
        ["verify your age", "age verification", "parental", "family link", "ask a parent"];
        ["payment method", "add a card", "add card", "billing"]; ["allow", "while using the app"]),
    lang!("de"; ["installieren"]; ["öffnen"]; ["deinstallieren"]; ["aktualisieren"]; ["kaufen", "abonnieren", "mieten"];
        ["anmelden", "einloggen", "konto hinzufügen"]; ["verstanden", "weiter"];
        ["nicht kompatibel", "inkompatibel"]; ["in deinem land nicht verfügbar", "nicht in deinem land", "element wurde nicht gefunden"];
        ["alter bestätigen", "bestätige dein alter", "bestätigen sie ihr alter", "altersüberprüfung", "altersprüfung", "eltern"];
        ["zahlungsmethode", "karte hinzufügen"]; ["zulassen", "bei verwendung der app"]),
    lang!("es"; ["instalar"]; ["abrir"]; ["desinstalar"]; ["actualizar"]; ["comprar", "suscribirse", "alquilar"];
        ["iniciar sesión", "acceder", "añadir cuenta"]; ["entendido", "continuar"];
        ["no es compatible", "incompatible"]; ["no está disponible en tu país", "no disponible en tu país", "elemento no encontrado"];
        ["verifica tu edad", "verificación de edad", "control parental", "padre"];
        ["forma de pago", "método de pago", "añadir tarjeta"]; ["permitir", "mientras la app esté en uso"]),
    lang!("fr"; ["installer"]; ["ouvrir"]; ["désinstaller"]; ["mettre à jour"]; ["acheter", "s'abonner", "louer"];
        ["se connecter", "connexion", "ajouter un compte"]; ["compris", "continuer"];
        ["n'est pas compatible", "incompatible"]; ["pas disponible dans votre pays", "indisponible dans votre pays", "élément introuvable"];
        ["vérifiez votre âge", "vérification de l'âge", "contrôle parental", "parent"];
        ["mode de paiement", "ajouter une carte"]; ["autoriser", "lorsque l'application est active"]),
    lang!("it"; ["installa"]; ["apri"]; ["disinstalla"]; ["aggiorna"]; ["acquista", "abbonati", "noleggia", "compra"];
        ["accedi", "aggiungi account"]; ["ok, capito", "capito", "continua"];
        ["non è compatibile", "incompatibile"]; ["non è disponibile nel tuo paese", "non disponibile nel tuo paese", "elemento non trovato"];
        ["verifica la tua età", "verifica dell'età", "controllo genitori", "genitore"];
        ["metodo di pagamento", "aggiungi una carta"]; ["consenti", "mentre l'app è in uso"]),
    lang!("pt"; ["instalar"]; ["abrir"]; ["desinstalar"]; ["atualizar", "actualizar"]; ["comprar", "assinar", "alugar"];
        ["fazer login", "iniciar sessão", "entrar", "adicionar conta"]; ["entendi", "continuar", "percebi"];
        ["não é compatível", "incompatível"]; ["não está disponível no seu país", "indisponível no seu país", "item não encontrado"];
        ["confirme sua idade", "verificação de idade", "controle parental", "controlo parental", "confirme a sua idade"];
        ["forma de pagamento", "método de pagamento", "adicionar cartão"]; ["permitir", "enquanto o app está em uso"]),
    lang!("nl"; ["installeren"]; ["openen"]; ["deïnstalleren", "verwijderen"]; ["updaten", "bijwerken"]; ["kopen", "abonneren", "huren"];
        ["inloggen", "aanmelden", "account toevoegen"]; ["begrepen", "doorgaan"];
        ["niet compatibel", "incompatibel"]; ["niet beschikbaar in je land", "niet beschikbaar in uw land", "item niet gevonden"];
        ["verifieer je leeftijd", "leeftijdsverificatie", "ouderlijk toezicht", "ouder"];
        ["betaalmethode", "kaart toevoegen"]; ["toestaan", "tijdens gebruik van de app"]),
    lang!("pl"; ["zainstaluj"]; ["otwórz"]; ["odinstaluj"]; ["zaktualizuj", "aktualizuj"]; ["kup", "subskrybuj", "wypożycz"];
        ["zaloguj się", "zaloguj", "dodaj konto"]; ["rozumiem", "dalej", "kontynuuj"];
        ["nie jest zgodn", "niezgodn"]; ["niedostępn", "nie znaleziono"];
        ["zweryfikuj swój wiek", "weryfikacja wieku", "kontrola rodzicielska", "rodzic"];
        ["metodę płatności", "metoda płatności", "dodaj kartę"]; ["zezwól", "podczas korzystania z aplikacji"]),
    lang!("sv"; ["installera"]; ["öppna"]; ["avinstallera"]; ["uppdatera"]; ["köp", "prenumerera", "hyr"];
        ["logga in", "lägg till konto"]; ["uppfattat", "fortsätt"];
        ["inte kompatibel", "inkompatibel"]; ["inte tillgänglig i ditt land", "objektet hittades inte"];
        ["bekräfta din ålder", "åldersverifiering", "föräldrakontroll", "förälder"];
        ["betalningsmetod", "lägg till kort"]; ["tillåt", "när appen används"]),
    lang!("nb"; ["installer"]; ["åpne"]; ["avinstaller"]; ["oppdater"]; ["kjøp", "abonner", "lei"];
        ["logg på", "logg inn", "legg til konto"]; ["greit", "fortsett", "forstått"];
        ["ikke kompatibel", "inkompatibel"]; ["ikke tilgjengelig i landet ditt", "fant ikke elementet"];
        ["bekreft alderen", "aldersbekreftelse", "foreldrekontroll", "forelder"];
        ["betalingsmetode", "legg til kort"]; ["tillat", "når appen er i bruk"]),
    lang!("ru"; ["установить"]; ["открыть"]; ["удалить"]; ["обновить"]; ["купить", "подписаться", "взять напрокат"];
        ["войти", "добавить аккаунт"]; ["понятно", "продолжить", "далее"];
        ["не поддерживается", "несовместим"]; ["недоступн", "не найден"];
        ["подтвердите возраст", "проверка возраста", "родительск"];
        ["способ оплаты", "добавить карту"]; ["разрешить", "при использовании приложения"]),
    lang!("tr"; ["yükle"]; ["aç"]; ["kaldır"]; ["güncelle"]; ["satın al", "abone ol", "kirala"];
        ["oturum aç", "giriş yap", "hesap ekle"]; ["anladım", "devam", "tamam, anladım"];
        ["uyumlu değil", "uyumsuz"]; ["ülkenizde kullanılamıyor", "ülkenizde mevcut değil", "öğe bulunamadı"];
        ["yaşınızı doğrulayın", "yaş doğrulama", "ebeveyn"];
        ["ödeme yöntemi", "kart ekle"]; ["izin ver", "uygulamayı kullanırken"]),
    lang!("ja"; ["インストール"]; ["開く"]; ["アンインストール"]; ["更新", "アップデート"]; ["購入", "定期購入", "レンタル"];
        ["ログイン", "ログインする", "アカウントを追加"]; ["了解", "続行", "わかりました"];
        ["互換性がありません", "対応していません"]; ["お住まいの国では", "見つかりません"];
        ["年齢確認", "年齢を確認", "保護者"];
        ["お支払い方法", "カードを追加"]; ["許可", "アプリの使用中のみ"]),
    lang!("ko"; ["설치"]; ["열기"]; ["삭제"]; ["업데이트"]; ["구매", "구독", "대여"];
        ["로그인", "계정 추가"]; ["확인했습니다", "계속", "알겠습니다"];
        ["호환되지 않", "지원되지 않"]; ["국가에서는", "찾을 수 없"];
        ["연령 확인", "나이 확인", "보호자"];
        ["결제 수단", "카드 추가"]; ["허용", "앱 사용 중에만"]),
    lang!("zh"; ["安装", "安裝"]; ["打开", "打開"]; ["卸载", "解除安裝", "卸載"]; ["更新"]; ["购买", "購買", "订阅", "訂閱", "租借"];
        ["登录", "登入", "添加账号", "新增帳戶"]; ["知道了", "继续", "繼續", "瞭解"];
        ["不兼容", "不相容", "无法安装"]; ["所在的国家", "所在的國家", "找不到"];
        ["验证年龄", "年龄验证", "驗證年齡", "家长", "家長"];
        ["付款方式", "支付方式", "添加银行卡"]; ["允许", "允許", "仅在使用该应用时"]),
];

/// A label folded for comparison: trimmed, spaces unified, lower case,
/// a trailing dot or ellipsis dropped.
pub fn fold(s: &str) -> String {
    let t: String = s
        .chars()
        .map(|c| {
            if c.is_whitespace() || c == '\u{a0}' {
                ' '
            } else {
                c
            }
        })
        .collect();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    t.trim_end_matches(['.', '…']).trim().to_lowercase()
}

fn label_in(label: &str, words: &[&str]) -> bool {
    !label.is_empty() && words.iter().any(|w| fold(w) == label)
}

fn part_of(text: &str, phrases: &[&str]) -> bool {
    phrases.iter().any(|p| text.contains(&fold(p)))
}

fn any_lang(f: impl Fn(&Lang) -> bool) -> bool {
    LANGS.iter().any(f)
}

/// Whether `label` (folded) is exactly the free Install button's.
pub fn is_install_label(label: &str) -> bool {
    any_lang(|l| label_in(label, l.install))
}

const CURRENCY_CHARS: &[char] = &[
    '$', '€', '£', '¥', '₩', '₺', '₽', '₹', '₪', '₫', '₴', '₦', '円', '元', '원', '฿', '₱', '₡',
];
const CURRENCY_WORDS: &[&str] = &[
    "usd", "eur", "gbp", "chf", "pln", "sek", "nok", "dkk", "try", "jpy", "krw", "cny", "rub",
    "zł", "kr", "kč", "руб", "tl", "rs", "inr", "brl", "r$", "us$",
];

/// A label that asks for money: short, with a digit and a currency sign or
/// code (or a buy word).
pub fn looks_like_price(label: &str) -> bool {
    if label.is_empty() || label.chars().count() > 40 || !label.chars().any(|c| c.is_ascii_digit())
    {
        return false;
    }
    let l = fold(label);
    l.contains(CURRENCY_CHARS)
        || l.split(|c: char| !c.is_alphanumeric() && c != '$')
            .any(|w| CURRENCY_WORDS.contains(&w))
        || any_lang(|g| g.buy.iter().any(|b| l.contains(&fold(b))))
}

/// A percentage a node shows (the download's progress bar), 0..=100.
pub fn percent(n: &UiNode) -> Option<u8> {
    [&n.text, &n.desc].into_iter().find_map(|t| {
        let t = t.trim();
        let num = t.strip_suffix('%')?.trim();
        let v: u32 = num.parse().ok()?;
        (v <= 100).then_some(v as u8)
    })
}

/// A button the buddy may press.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub label: String,
    pub id: String,
    pub class: String,
    pub bounds: (i32, i32, i32, i32),
}

impl Hit {
    /// The middle of the button.
    pub fn centre(&self) -> (i32, i32) {
        (
            (self.bounds.0 + self.bounds.2) / 2,
            (self.bounds.1 + self.bounds.3) / 2,
        )
    }

    /// For the job log: which node was pressed.
    pub fn describe(&self) -> String {
        format!(
            "\"{}\" ({}, id {}, bounds [{},{}][{},{}])",
            self.label,
            self.class,
            if self.id.is_empty() { "-" } else { &self.id },
            self.bounds.0,
            self.bounds.1,
            self.bounds.2,
            self.bounds.3
        )
    }
}

/// What the screen shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Screen {
    /// The free Install button: press it.
    Install(Hit),
    /// After the Install: the one safe confirmation to press.
    Confirm(Hit),
    /// Do not tap anything: why.
    Stop(Stop),
    /// Nothing to read yet, or no button this program knows: (why).
    Unclear(String),
}

/// A state where the buddy never presses anything.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stop {
    Locked,
    /// A price (the label): never bought.
    Paid(String),
    /// Open / Uninstall: the app is on the phone.
    Installed,
    Update,
    Incompatible,
    Unavailable,
    SignIn,
    AgeGate,
    PaymentSheet,
    PermissionSheet,
    /// Another app is on top (its package).
    Elsewhere(String),
}

impl Stop {
    /// What the user is told.
    pub fn say(&self) -> String {
        match self {
            Stop::Locked => "The phone is locked: unlock it (buddy never unlocks it for this) and try again.".into(),
            Stop::Paid(p) => format!("This app is not free (the store asks {p}): buddy never buys anything. Nothing was done."),
            Stop::Installed => "The store shows Open or Uninstall: the app is on the phone already. Nothing was done.".into(),
            Stop::Update => "The store offers an Update: the app is on the phone already. Nothing was done.".into(),
            Stop::Incompatible => "The store says the app is not compatible with this phone. Nothing was done.".into(),
            Stop::Unavailable => "The store says the app is not available here (your country or this phone). Nothing was done.".into(),
            Stop::SignIn => "The store asks to sign in: sign in to Google Play on the phone first (buddy handles no accounts). Nothing was done.".into(),
            Stop::AgeGate => "The store asks for an age or parental check: buddy never answers it. Nothing was done.".into(),
            Stop::PaymentSheet => "The store shows a payment sheet: buddy never pays. Nothing was done.".into(),
            Stop::PermissionSheet => "A permission or system dialog is on the screen: buddy does not answer it. Nothing more was tapped.".into(),
            Stop::Elsewhere(p) => format!("Another app ({p}) is on the screen, not the Play Store."),
        }
    }
}

fn texts_of(n: &UiNode) -> impl Iterator<Item = String> + '_ {
    [&n.text, &n.desc]
        .into_iter()
        .map(|t| fold(t))
        .filter(|t| !t.is_empty())
}

fn is_keyguard(n: &UiNode) -> bool {
    if n.package != "com.android.systemui" && !n.package.contains("keyguard") {
        return false;
    }
    let id = n.id.to_lowercase();
    [
        "keyguard",
        "lockscreen",
        "lock_screen",
        "lockpatternview",
        "bouncer",
        "notification_panel",
    ]
    .iter()
    .any(|k| id.contains(k))
        || n.desc.to_lowercase().contains("lock screen")
}

fn is_system_dialog(n: &UiNode) -> bool {
    matches!(
        n.package.as_str(),
        "com.android.permissioncontroller"
            | "com.google.android.permissioncontroller"
            | "com.android.packageinstaller"
            | "com.google.android.packageinstaller"
            | "android"
    )
}

/// Which screen this is. `after_tap`: the Install was pressed, so one
/// confirmation sheet may be answered ([`Screen::Confirm`]); and the
/// states "installed", "update" and "download running" are no longer
/// refusals (see [`Stop`]'s uses in the flow).
pub fn classify(nodes: &[UiNode], after_tap: bool) -> Screen {
    if nodes.is_empty() {
        return Screen::Unclear("the screen showed nothing".into());
    }
    if nodes.iter().any(is_keyguard) {
        return Screen::Stop(Stop::Locked);
    }
    if nodes.iter().any(is_system_dialog) {
        return Screen::Stop(Stop::PermissionSheet);
    }
    let store = nodes.iter().filter(|n| n.package == VENDING).count();
    let gms = nodes
        .iter()
        .any(|n| n.package == "com.google.android.gms" && (n.clickable || !n.text.is_empty()));
    if store == 0 && !gms {
        let top = nodes
            .iter()
            .find(|n| !n.package.is_empty())
            .map(|n| n.package.clone())
            .unwrap_or_default();
        return Screen::Stop(Stop::Elsewhere(top));
    }
    // (every short text and every button of the screen)
    let short: Vec<String> = nodes
        .iter()
        .flat_map(texts_of)
        .filter(|t| t.chars().count() <= 160)
        .collect();
    let buttons: Vec<(&UiNode, String)> = nodes
        .iter()
        .filter(|n| n.clickable && n.enabled)
        .filter_map(|n| {
            let l = [&n.text, &n.desc]
                .into_iter()
                .map(|t| fold(t))
                .find(|t| !t.is_empty())?;
            Some((n, l))
        })
        .collect();
    // (the dialogs and sheets that stop everything)
    if short.iter().any(|t| any_lang(|l| part_of(t, l.age))) {
        return Screen::Stop(Stop::AgeGate);
    }
    if short.iter().any(|t| any_lang(|l| part_of(t, l.payment))) {
        return Screen::Stop(Stop::PaymentSheet);
    }
    if buttons
        .iter()
        .any(|(_, l)| any_lang(|g| label_in(l, g.sign_in)))
        || nodes
            .iter()
            .any(|n| n.id.to_lowercase().contains("sign_in") && n.clickable)
    {
        return Screen::Stop(Stop::SignIn);
    }
    if nodes
        .iter()
        .any(|n| n.package == "com.google.android.gms" && n.clickable && n.enabled)
    {
        // (a sheet of the play services that is not a sign-in: not ours)
        return Screen::Stop(Stop::PermissionSheet);
    }
    // (money: a price button, or a buy word as a whole label)
    if let Some((n, l)) = buttons.iter().find(|(n, l)| {
        looks_like_price(&n.text) || looks_like_price(&n.desc) || any_lang(|g| label_in(l, g.buy))
    }) {
        let shown = if n.text.is_empty() {
            n.desc.clone()
        } else {
            n.text.clone()
        };
        let _ = l;
        return Screen::Stop(Stop::Paid(shown));
    }
    if short
        .iter()
        .any(|t| any_lang(|l| part_of(t, l.unavailable)))
    {
        return Screen::Stop(Stop::Unavailable);
    }
    if short
        .iter()
        .any(|t| any_lang(|l| part_of(t, l.incompatible)))
    {
        return Screen::Stop(Stop::Incompatible);
    }
    if after_tap {
        // (one confirmation: the sole button of its kind, on a screen with
        // no refusal above - those returned already)
        let conf: Vec<&(&UiNode, String)> = buttons
            .iter()
            .filter(|(_, l)| any_lang(|g| label_in(l, g.confirm)))
            .collect();
        if let [(n, l)] = conf.as_slice()
            && n.package == VENDING
            && !buttons
                .iter()
                .any(|(_, b)| any_lang(|g| label_in(b, g.allow)))
        {
            return Screen::Confirm(hit(n, l));
        }
        if conf.len() > 1 {
            return Screen::Unclear("several confirmation buttons on the screen".into());
        }
    }
    let has = |f: &dyn Fn(&Lang) -> &'static [&'static str]| {
        buttons.iter().any(|(_, l)| any_lang(|g| label_in(l, f(g))))
    };
    if has(&|g| g.update) {
        return Screen::Stop(Stop::Update);
    }
    let installs: Vec<&(&UiNode, String)> = buttons
        .iter()
        .filter(|(_, l)| any_lang(|g| label_in(l, g.install)))
        .collect();
    if installs.is_empty() {
        if has(&|g| g.open) || has(&|g| g.uninstall) {
            return Screen::Stop(Stop::Installed);
        }
        // (an Install that is there but grey: not pressed)
        let grey = nodes.iter().any(|n| {
            (!n.enabled || !n.clickable)
                && texts_of(n).any(|t| any_lang(|g| label_in(&t, g.install)))
        });
        return Screen::Unclear(if grey {
            "the Install button is not enabled".into()
        } else if nodes.iter().any(|n| n.class.ends_with("ProgressBar")) && !after_tap {
            "the page is still loading".into()
        } else {
            "no Install button this program knows".into()
        });
    }
    if has(&|g| g.open) {
        return Screen::Stop(Stop::Installed);
    }
    // (two Install buttons: the store's primary button by its id, else the
    // topmost - never three or more)
    let pick = match installs.as_slice() {
        [one] => *one,
        [a, b] => {
            let primary = |n: &UiNode| {
                n.id.ends_with(":id/right_button") || n.id.ends_with(":id/install_button")
            };
            match (primary(a.0), primary(b.0)) {
                (true, false) => a,
                (false, true) => b,
                _ => {
                    if (a.0.bounds.0 - b.0.bounds.0).abs() > 40 {
                        return Screen::Unclear("two Install buttons side by side".into());
                    }
                    if a.0.bounds.1 <= b.0.bounds.1 { a } else { b }
                }
            }
        }
        _ => return Screen::Unclear("several Install buttons on the screen".into()),
    };
    let (n, l) = pick;
    let h = hit(n, l);
    let (bl, bt, br, bb) = h.bounds;
    if br - bl < 20 || bb - bt < 20 || bl < 0 || bt < 0 || br > 20_000 || bb > 20_000 {
        return Screen::Unclear("the Install button's place on the screen is not valid".into());
    }
    Screen::Install(h)
}

fn hit(n: &UiNode, label: &str) -> Hit {
    let _ = label;
    Hit {
        label: if n.text.is_empty() {
            n.desc.clone()
        } else {
            n.text.clone()
        },
        id: n.id.clone(),
        class: n.class.clone(),
        bounds: n.bounds,
    }
}

/// The download's progress shown on the store's page (a "37%" node).
pub fn progress(nodes: &[UiNode]) -> Option<u8> {
    nodes
        .iter()
        .filter(|n| n.package == VENDING)
        .find_map(percent)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(text: &str, clickable: bool) -> UiNode {
        UiNode {
            text: text.into(),
            package: VENDING.into(),
            class: "android.widget.Button".into(),
            clickable,
            enabled: true,
            bounds: (60, 1500, 1020, 1620),
            ..Default::default()
        }
    }

    #[test]
    fn targets() {
        assert_eq!(
            parse_target(" com.example.app ").unwrap(),
            "com.example.app"
        );
        for u in [
            "https://play.google.com/store/apps/details?id=org.mozilla.firefox",
            "http://play.google.com/store/apps/details?hl=de&id=org.mozilla.firefox&gl=US",
            "play.google.com/store/apps/details?id=org.mozilla.firefox#x",
            "market://details?id=org.mozilla.firefox",
        ] {
            assert_eq!(parse_target(u).unwrap(), "org.mozilla.firefox", "{u}");
        }
        for bad in [
            "",
            "firefox",
            "https://example.com/store/apps/details?id=a.b",
            "https://play.google.com/store/apps/details",
            "https://play.google.com/store/apps/details?id=a b",
            "https://play.google.com/store/apps/details?id=../x",
            "https://play.google.com/store/apps/details?id=a.b;rm -rf /",
            "com.example.app\n",
            "a.b c.d",
        ] {
            // ("com.example.app\n" trims to a package, so skip that one)
            if bad.trim() == "com.example.app" {
                continue;
            }
            assert!(parse_target(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn dump_parse_and_entities() {
        let xml = "<?xml version='1.0'?><hierarchy><node index=\"0\" text=\"A &amp; B &gt; C &#228;\" resource-id=\"x:id/y\" class=\"c\" package=\"p\" content-desc=\"d>e\" clickable=\"true\" enabled=\"false\" bounds=\"[1,2][30,40]\" /><nodes/></hierarchy>";
        let v = parse_dump(xml);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].text, "A & B > C ä");
        assert_eq!(v[0].desc, "d>e");
        assert!(v[0].clickable && !v[0].enabled);
        assert_eq!(v[0].bounds, (1, 2, 30, 40));
        assert!(parse_dump("garbage <node").len() <= 1);
        assert!(parse_dump("").is_empty());
    }

    #[test]
    fn install_is_exact_and_clickable() {
        // the decoys: a longer label, a text that is not a button
        assert_eq!(
            classify(&[n("Install on more devices", true)], false),
            Screen::Unclear("no Install button this program knows".into())
        );
        assert!(matches!(
            classify(&[n("Install", false)], false),
            Screen::Unclear(_)
        ));
        let s = classify(&[n("Install", true)], false);
        let Screen::Install(h) = s else {
            panic!("{s:?}")
        };
        assert_eq!(h.centre(), (540, 1560));
    }

    #[test]
    fn prices() {
        for p in [
            "€4.99", "$0.99", "4,99 €", "4,99 zł", "R$ 9,90", "¥160", "₩1,200", "Buy $2",
            "CHF 3.50", "12 kr",
        ] {
            assert!(looks_like_price(p), "{p}");
        }
        for p in ["Install", "10M+", "4.5", "12 MB", "Open"] {
            assert!(!looks_like_price(p), "{p}");
        }
        assert!(matches!(
            classify(&[n("€4.99", true)], false),
            Screen::Stop(Stop::Paid(_))
        ));
        // a price beside an Install: never pressed
        assert!(matches!(
            classify(&[n("Install", true), n("€4.99", true)], false),
            Screen::Stop(Stop::Paid(_))
        ));
    }

    #[test]
    fn states() {
        assert_eq!(
            classify(&[n("Open", true), n("Uninstall", true)], false),
            Screen::Stop(Stop::Installed)
        );
        assert_eq!(
            classify(&[n("Update", true), n("Uninstall", true)], false),
            Screen::Stop(Stop::Update)
        );
        assert_eq!(
            classify(
                &[n("Your device isn't compatible with this version.", false)],
                false
            ),
            Screen::Stop(Stop::Incompatible)
        );
        assert_eq!(
            classify(
                &[n("This item isn't available in your country.", false)],
                false
            ),
            Screen::Stop(Stop::Unavailable)
        );
        assert_eq!(
            classify(&[n("Sign in", true)], false),
            Screen::Stop(Stop::SignIn)
        );
        assert_eq!(
            classify(
                &[n("Verify your age to continue", false), n("Continue", true)],
                true
            ),
            Screen::Stop(Stop::AgeGate)
        );
        assert_eq!(
            classify(
                &[n("Add a payment method", false), n("Continue", true)],
                true
            ),
            Screen::Stop(Stop::PaymentSheet)
        );
        let mut k = n("", false);
        k.package = "com.android.systemui".into();
        k.id = "com.android.systemui:id/keyguard_host_view".into();
        assert_eq!(classify(&[k], false), Screen::Stop(Stop::Locked));
        let mut o = n("Home", false);
        o.package = "com.android.launcher3".into();
        assert!(matches!(
            classify(&[o], false),
            Screen::Stop(Stop::Elsewhere(_))
        ));
    }

    #[test]
    fn confirm_only_after_tap_and_alone() {
        let c = [n("Got it", true)];
        assert!(matches!(classify(&c, false), Screen::Unclear(_)));
        assert!(matches!(classify(&c, true), Screen::Confirm(_)));
        // two such buttons: not safely identified
        let two = [n("Got it", true), n("Continue", true)];
        assert!(matches!(classify(&two, true), Screen::Unclear(_)));
        // with a price or an Install on the screen: not a confirmation
        let with_price = [n("Continue", true), n("€1.00", true)];
        assert!(matches!(
            classify(&with_price, true),
            Screen::Stop(Stop::Paid(_))
        ));
    }

    #[test]
    fn two_installs() {
        let mut a = n("Install", true);
        a.id = "com.android.vending:id/right_button".into();
        let mut b = n("Install", true);
        b.bounds = (60, 2000, 1020, 2120);
        let Screen::Install(h) = classify(&[b.clone(), a.clone()], false) else {
            panic!()
        };
        assert_eq!(h.bounds.1, 1500);
        // three: not pressed
        assert!(matches!(
            classify(&[a.clone(), b.clone(), b], false),
            Screen::Unclear(_)
        ));
    }

    #[test]
    fn progress_bar() {
        let mut p = n("", false);
        p.desc = "37%".into();
        assert_eq!(progress(&[p]), Some(37));
        let mut q = n("", false);
        q.desc = "370%".into();
        assert_eq!(progress(&[q]), None);
    }
}
