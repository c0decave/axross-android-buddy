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
//! "Install" in one of 22 languages ([`LANGS`]) in the page's header
//! ([`Layout`]) - and, after it, at most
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
    /// The index (in the list [`parse_dump`] returns) of the node this one
    /// is inside; None for the root and for a flat dump.
    pub parent: Option<usize>,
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

/// The `<node …>` elements of a dump, in document order, each with the
/// index of the node it is inside (`<node …> … </node>` nesting; a flat
/// list of `<node … />` has none). Attribute values are read quote to
/// quote (a `>` inside one is text), entities undone; a node without
/// readable bounds gets none (0,0,0,0). At most [`MAX_NODES`].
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
    let b = xml.as_bytes();
    let mut out: Vec<UiNode> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    let mut at = 0;
    while let Some(i) = xml[at..].find('<') {
        let s = at + i;
        if xml[s..].starts_with("</node") {
            open.pop();
            at = s + 6;
            continue;
        }
        let mut p = s + 5;
        // (the next byte must end the name: `<node ` and not `<nodes`)
        if !xml[s..].starts_with("<node") || !b.get(p).is_some_and(|c| c.is_ascii_whitespace()) {
            at = s + 1;
            continue;
        }
        let mut n = UiNode {
            enabled: true,
            parent: open.last().copied(),
            ..Default::default()
        };
        let mut closed = false;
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
                    closed = true;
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
        if !closed {
            open.push(out.len() - 1);
        }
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

/// The 22 languages: en de es fr it pt nl pl sv nb ru tr ja ko zh, and
/// id vi uk cs th hi ar. Every table here is unverified against a real
/// phone (docs/APPS.md); a language missing here goes to the manual way.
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
    lang!("id"; ["instal"]; ["buka"]; ["copot pemasangan", "uninstal"]; ["perbarui", "update"]; ["beli", "berlangganan", "sewa"];
        ["masuk", "login", "tambahkan akun"]; ["mengerti", "lanjutkan", "oke"];
        ["tidak kompatibel"]; ["tidak tersedia di negara anda", "item tidak ditemukan"];
        ["verifikasi usia", "kontrol orang tua"];
        ["metode pembayaran", "tambahkan kartu"]; ["izinkan", "saat aplikasi digunakan"]),
    lang!("vi"; ["cài đặt"]; ["mở"]; ["gỡ cài đặt"]; ["cập nhật"]; ["mua", "đăng ký", "thuê"];
        ["đăng nhập", "thêm tài khoản"]; ["đã hiểu", "tiếp tục"];
        ["không tương thích"]; ["không có sẵn ở quốc gia của bạn", "không tìm thấy mục"];
        ["xác minh độ tuổi", "phụ huynh"];
        ["phương thức thanh toán", "thêm thẻ"]; ["cho phép", "khi dùng ứng dụng"]),
    lang!("uk"; ["установити"]; ["відкрити"]; ["видалити"]; ["оновити"]; ["купити", "підписатися", "взяти напрокат"];
        ["увійти", "додати обліковий запис"]; ["зрозуміло", "продовжити", "далі"];
        ["несумісн"]; ["недоступн", "не знайдено"];
        ["підтвердьте вік", "перевірка віку", "батьківськ"];
        ["спосіб оплати", "додати картку"]; ["дозволити", "під час використання додатка"]),
    lang!("cs"; ["instalovat"]; ["otevřít"]; ["odinstalovat"]; ["aktualizovat"]; ["koupit", "předplatit", "půjčit"];
        ["přihlásit se", "přidat účet"]; ["rozumím", "pokračovat"];
        ["není kompatibilní", "nekompatibilní"]; ["není ve vaší zemi k dispozici", "položka nenalezena"];
        ["ověřte svůj věk", "ověření věku", "rodičovská kontrola"];
        ["způsob platby", "přidat kartu"]; ["povolit", "při používání aplikace"]),
    lang!("th"; ["ติดตั้ง"]; ["เปิด"]; ["ถอนการติดตั้ง"]; ["อัปเดต"]; ["ซื้อ", "สมัครสมาชิก", "เช่า"];
        ["ลงชื่อเข้าใช้", "เพิ่มบัญชี"]; ["รับทราบ", "ดำเนินการต่อ"];
        ["ไม่รองรับ"]; ["ไม่พร้อมใช้งานในประเทศ", "ไม่พบรายการ"];
        ["ยืนยันอายุ", "ผู้ปกครอง"];
        ["วิธีการชำระเงิน", "เพิ่มบัตร"]; ["อนุญาต", "ขณะใช้แอป"]),
    lang!("hi"; ["इंस्टॉल करें", "इंस्टॉल"]; ["खोलें"]; ["अनइंस्टॉल करें", "अनइंस्टॉल"]; ["अपडेट करें", "अपडेट"]; ["खरीदें", "सदस्यता लें", "किराये पर लें"];
        ["साइन इन करें", "खाता जोड़ें"]; ["ठीक है", "जारी रखें"];
        ["संगत नहीं"]; ["आपके देश में उपलब्ध नहीं", "आइटम नहीं मिला"];
        ["उम्र की पुष्टि", "माता-पिता"];
        ["भुगतान का तरीका", "कार्ड जोड़ें"]; ["अनुमति दें", "ऐप्लिकेशन के इस्तेमाल के दौरान"]),
    lang!("ar"; ["تثبيت"]; ["فتح"]; ["إلغاء التثبيت"]; ["تحديث"]; ["شراء", "اشتراك", "استئجار"];
        ["تسجيل الدخول", "إضافة حساب"]; ["حسنًا", "متابعة", "فهمت"];
        ["غير متوافق"]; ["غير متاح في بلدك", "لم يتم العثور على العنصر"];
        ["التحقق من العمر", "الرقابة الأبوية"];
        ["طريقة الدفع", "إضافة بطاقة"]; ["السماح", "أثناء استخدام التطبيق"]),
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
    '₸', '₼', '₾',
];
const CURRENCY_WORDS: &[&str] = &[
    "usd",
    "eur",
    "gbp",
    "chf",
    "pln",
    "sek",
    "nok",
    "dkk",
    "try",
    "jpy",
    "krw",
    "cny",
    "rub",
    "zł",
    "kr",
    "kč",
    "руб",
    "tl",
    "rs",
    "inr",
    "brl",
    "r$",
    "us$",
    "rp",
    "rm",
    "ft",
    "kn",
    "лв",
    "lei",
    "din",
    "грн",
    "₫",
    "บาท",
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
    /// The page's title as read next to the button (what the buddy takes
    /// to be the app's name); empty when none.
    pub title: String,
}

impl Hit {
    /// The middle of the button.
    pub fn centre(&self) -> (i32, i32) {
        (
            (self.bounds.0 + self.bounds.2) / 2,
            (self.bounds.1 + self.bounds.3) / 2,
        )
    }

    /// The same button again: label, id, class and place (the title is
    /// compared by the callers that need it).
    pub fn same_node(&self, o: &Hit) -> bool {
        self.label == o.label && self.id == o.id && self.class == o.class && self.bounds == o.bounds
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
    /// The free Install button of the page's header: press it (after the
    /// caller has proved which page it is: [`page_proof`]).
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
    /// The page is another app's (its package, as the screen names it).
    WrongPage(String),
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
            Stop::WrongPage(p) => format!("The store's page on the screen is another app's ({p}), not the one asked for. Nothing was tapped."),
        }
    }
}

// ------------------------------------------------------------------ data

/// What this program assumes of the Play Store's own screen, as data: the
/// resource ids and words of the page's parts. NONE OF THIS IS VERIFIED
/// AGAINST A REAL PHONE yet (docs/APPS.md, "Fetch APK"); it is the part to
/// correct from a user's redacted dump. A wrong entry makes the buddy
/// refuse (and offer the manual way), never tap something else: the
/// classifier presses only what these tables AND the page proof agree on.
pub struct Layout {
    /// Ends of the resource id of the details page's own primary button.
    pub primary_ids: &'static [&'static str],
    /// Ends of the resource id of the page's title.
    pub title_ids: &'static [&'static str],
    /// Classes (last part) of scrolling lists; one is the page itself.
    pub list_classes: &'static [&'static str],
    /// How many of those may enclose the primary button (the page's own).
    pub max_list_nesting: usize,
    /// Words (whole tokens of a resource id) of lists, carousels and ads.
    pub list_id_words: &'static [&'static str],
    /// The labels that mark an advertisement (compared whole, folded).
    pub ad_labels: &'static [&'static str],
    /// How far below the title's bottom edge the primary button may start
    /// (pixels of the screen the dump is of).
    pub header_reach: i32,
    /// How far an advertisement's marker may lie from a button to taint it.
    pub ad_reach: i32,
    /// Words (tokens of a resource id) of a dialog or sheet.
    pub dialog_id_words: &'static [&'static str],
    /// Words (in a lower-cased text, description or id) of an account's
    /// name or address: those values are cut out of a saved dump.
    pub account_words: &'static [&'static str],
}

/// The built-in tables.
pub static LAYOUT: Layout = Layout {
    primary_ids: &[":id/right_button", ":id/install_button"],
    title_ids: &[":id/title", ":id/title_text", ":id/app_title"],
    list_classes: &[
        "RecyclerView",
        "ListView",
        "GridView",
        "ViewPager",
        "ViewPager2",
        "HorizontalScrollView",
    ],
    max_list_nesting: 1,
    list_id_words: &[
        "ad",
        "ads",
        "carousel",
        "cluster",
        "similar",
        "related",
        "recommended",
        "suggested",
        "promo",
        "promoted",
        "sponsored",
        "banner",
        "upsell",
    ],
    ad_labels: &[
        "ad",
        "sponsored",
        "anzeige",
        "gesponsert",
        "anuncio",
        "patrocinado",
        "annonce",
        "sponsorisé",
        "annuncio",
        "sponsorizzato",
        "anúncio",
        "advertentie",
        "gesponsord",
        "reklama",
        "sponsrad",
        "annonse",
        "реклама",
        "reklam",
        "広告",
        "광고",
        "广告",
        "廣告",
    ],
    header_reach: 700,
    ad_reach: 120,
    dialog_id_words: &[
        "dialog", "alert", "sheet", "positive", "button1", "modal", "popup",
    ],
    account_words: &[
        "account",
        "avatar",
        "profile",
        "email",
        "e-mail",
        "signed in",
        "konto",
        "compte",
        "cuenta",
        "conta",
        "profil",
        "profilo",
        "аккаунт",
        "账号",
        "帐号",
        "帳戶",
        "アカウント",
        "계정",
        "hesap",
    ],
};

/// What the caller knows when it asks "which screen is this".
pub struct Ctx<'a> {
    /// The app the page must be.
    pub package: &'a str,
    /// The Install was pressed: one confirmation may be answered, and the
    /// states "installed", "update" and "download running" are no longer
    /// refusals (see [`Stop`]'s uses in the flow).
    pub after_tap: bool,
    /// The title the page had when the Install was pressed (a changed one
    /// is not answered).
    pub title: Option<&'a str>,
    pub layout: &'a Layout,
}

impl<'a> Ctx<'a> {
    pub fn new(package: &'a str, after_tap: bool) -> Ctx<'a> {
        Ctx {
            package,
            after_tap,
            title: None,
            layout: &LAYOUT,
        }
    }
}

// ------------------------------------------------------------ classifier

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

/// The words of a resource id after its `:id/`, lower case.
fn id_tokens(id: &str) -> Vec<String> {
    let tail = id.rsplit('/').next().unwrap_or(id);
    tail.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn has_word(id: &str, words: &[&str]) -> bool {
    id_tokens(id).iter().any(|t| words.contains(&t.as_str()))
}

/// The nodes `i` is inside, nearest first.
fn ancestors(nodes: &[UiNode], i: usize) -> Vec<usize> {
    let mut v = Vec::new();
    let mut at = nodes[i].parent;
    while let Some(p) = at {
        // (a parent is always an earlier node: the walk ends)
        if p >= nodes.len() || v.len() > 128 {
            break;
        }
        v.push(p);
        at = nodes[p].parent;
    }
    v
}

fn class_tail(c: &str) -> &str {
    c.rsplit('.').next().unwrap_or(c)
}

fn is_ad_label(l: &str, layout: &Layout) -> bool {
    layout.ad_labels.iter().any(|w| {
        let w = fold(w);
        l == w || l.starts_with(&format!("{w} ·")) || l.starts_with(&format!("{w} -"))
    })
}

/// The node is part of a list or carousel of the page, or of something
/// the ids call an advertisement.
fn in_list_or_ad(nodes: &[UiNode], i: usize, layout: &Layout) -> bool {
    let anc = ancestors(nodes, i);
    let lists = anc
        .iter()
        .filter(|a| layout.list_classes.contains(&class_tail(&nodes[**a].class)))
        .count();
    if lists > layout.max_list_nesting {
        return true;
    }
    std::iter::once(i)
        .chain(anc)
        .any(|a| has_word(&nodes[a].id, layout.list_id_words))
}

/// An advertisement's marker (Ad, Sponsored) inside the button's parent or
/// grandparent, or lying close to the button on the screen.
fn near_ad(nodes: &[UiNode], i: usize, layout: &Layout) -> bool {
    let b = nodes[i].bounds;
    let anc = ancestors(nodes, i);
    let marker = |n: &UiNode| texts_of(n).any(|t| is_ad_label(&t, layout));
    for (j, n) in nodes.iter().enumerate() {
        if j == i || !marker(n) {
            continue;
        }
        let nb = n.bounds;
        let overlap = nb.0 < b.2 && nb.2 > b.0;
        let close = nb.3 >= b.1 - layout.ad_reach && nb.1 <= b.3 + layout.ad_reach;
        if overlap && close {
            return true;
        }
        // (a marker in the button's own parent or grandparent - but never
        // one that holds the whole page's list)
        let up = ancestors(nodes, j);
        if anc
            .iter()
            .take(2)
            .any(|a| up.contains(a) && !layout.list_classes.contains(&class_tail(&nodes[*a].class)))
        {
            return true;
        }
    }
    false
}

/// The page's title: the first text of the store that is not a button,
/// not a label this program knows and not an advertisement's marker -
/// by the title ids first.
fn title_index(nodes: &[UiNode], layout: &Layout) -> Option<usize> {
    let plain = |n: &UiNode| {
        n.package == VENDING
            && !n.clickable
            && !n.text.trim().is_empty()
            && n.text.chars().count() <= 120
    };
    nodes
        .iter()
        .position(|n| plain(n) && layout.title_ids.iter().any(|s| n.id.ends_with(s)))
        .or_else(|| {
            nodes.iter().position(|n| {
                let l = fold(&n.text);
                plain(n)
                    && !is_ad_label(&l, layout)
                    && !is_install_label(&l)
                    && !looks_like_price(&n.text)
                    && percent(n).is_none()
            })
        })
}

/// The page's title as the store shows it (None: none found).
pub fn page_title(nodes: &[UiNode]) -> Option<String> {
    title_index(nodes, &LAYOUT).map(|i| nodes[i].text.trim().to_owned())
}

/// A package named on the screen that is not `want`: a title that is a
/// package name, or a `details?id=` link.
fn foreign_package(nodes: &[UiNode], want: &str, layout: &Layout) -> Option<String> {
    if let Some(i) = title_index(nodes, layout) {
        let t = nodes[i].text.trim();
        if cmd::is_package(t) && t != want {
            return Some(t.to_owned());
        }
    }
    nodes.iter().find_map(|n| {
        [&n.text, &n.desc].into_iter().find_map(|t| {
            let id = id_in_link(t)?;
            (id != want).then_some(id)
        })
    })
}

/// The package a `details?id=` link names (in a text or an intent).
pub fn id_in_link(t: &str) -> Option<String> {
    let at = t.find("details?")?;
    let rest = &t[at + 8..];
    let v = rest
        .split('&')
        .find_map(|kv| kv.trim_start().strip_prefix("id="))?;
    let id: String = v
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.'))
        .collect();
    cmd::is_package(&id).then_some(id)
}

fn valid_bounds(b: (i32, i32, i32, i32)) -> bool {
    let (bl, bt, br, bb) = b;
    !(br - bl < 20 || bb - bt < 20 || bl < 0 || bt < 0 || br > 20_000 || bb > 20_000)
}

/// Which screen this is, for the page of `ctx.package`. An Install comes
/// back only from the header of the page: not in a list or carousel, not
/// near an advertisement's marker, below the title and close to it, and
/// the page not another app's. Several candidates are never decided by a
/// guess: one with the store's primary id, else nothing.
pub fn classify(nodes: &[UiNode], ctx: &Ctx) -> Screen {
    let layout = ctx.layout;
    let after_tap = ctx.after_tap;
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
    if let Some(other) = foreign_package(nodes, ctx.package, layout) {
        return Screen::Stop(Stop::WrongPage(other));
    }
    // (every short text and every button of the screen)
    let short: Vec<String> = nodes
        .iter()
        .flat_map(texts_of)
        .filter(|t| t.chars().count() <= 160)
        .collect();
    let buttons: Vec<(usize, &UiNode, String)> = nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.clickable && n.enabled)
        .filter_map(|(i, n)| {
            let l = [&n.text, &n.desc]
                .into_iter()
                .map(|t| fold(t))
                .find(|t| !t.is_empty())?;
            Some((i, n, l))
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
        .any(|(_, _, l)| any_lang(|g| label_in(l, g.sign_in)))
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
    if let Some((_, n, _)) = buttons.iter().find(|(_, n, l)| {
        looks_like_price(&n.text) || looks_like_price(&n.desc) || any_lang(|g| label_in(l, g.buy))
    }) {
        let shown = if n.text.is_empty() {
            n.desc.clone()
        } else {
            n.text.clone()
        };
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
    let title_i = title_index(nodes, layout);
    let title_text = title_i.map(|i| nodes[i].text.trim().to_owned());
    if after_tap {
        // (one confirmation: the sole button of its kind, in a dialog or
        // sheet, on a screen with no refusal above - those returned already)
        let conf: Vec<&(usize, &UiNode, String)> = buttons
            .iter()
            .filter(|(_, _, l)| any_lang(|g| label_in(l, g.confirm)))
            .collect();
        if let [(i, n, l)] = conf.as_slice()
            && n.package == VENDING
            && !buttons
                .iter()
                .any(|(_, _, b)| any_lang(|g| label_in(b, g.allow)))
        {
            if !valid_bounds(n.bounds) {
                return Screen::Unclear("the confirmation button's place is not valid".into());
            }
            let in_dialog = std::iter::once(*i)
                .chain(ancestors(nodes, *i))
                .any(|a| has_word(&nodes[a].id, layout.dialog_id_words));
            if !in_dialog {
                return Screen::Unclear(
                    "a Continue / Got it button that is not in a dialog or sheet".into(),
                );
            }
            if let (Some(want), Some(now)) = (ctx.title, title_text.as_deref())
                && want != now
            {
                return Screen::Unclear("the page changed since the tap".into());
            }
            return Screen::Confirm(hit(n, l, title_text.as_deref().unwrap_or("")));
        }
        if conf.len() > 1 {
            return Screen::Unclear("several confirmation buttons on the screen".into());
        }
    }
    let has = |f: &dyn Fn(&Lang) -> &'static [&'static str]| {
        buttons
            .iter()
            .any(|(_, _, l)| any_lang(|g| label_in(l, f(g))))
    };
    if has(&|g| g.update) {
        return Screen::Stop(Stop::Update);
    }
    let installs: Vec<&(usize, &UiNode, String)> = buttons
        .iter()
        .filter(|(_, _, l)| any_lang(|g| label_in(l, g.install)))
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
    // (only the page's own primary action: of the store, in the header
    // zone under the title, in no list or carousel, near no ad marker -
    // and the FIRST labelled button of that zone in reading order, so a
    // page whose own button is not an Install never hands the choice to
    // some other Install)
    let Some(ti) = title_i else {
        return Screen::Unclear(
            "no page title found beside the Install button: the layout is not known".into(),
        );
    };
    let tb = nodes[ti].bounds;
    let mut zone: Vec<&(usize, &UiNode, String)> = buttons
        .iter()
        .filter(|(_, n, _)| {
            n.package == VENDING
                && n.bounds.1 >= tb.3 - 10
                && n.bounds.1 - tb.3 <= layout.header_reach
        })
        .collect();
    zone.sort_by_key(|(_, n, _)| (n.bounds.1, n.bounds.0));
    let candidate = |i: usize| {
        installs.iter().any(|(k, _, _)| *k == i)
            && !in_list_or_ad(nodes, i, layout)
            && !near_ad(nodes, i, layout)
    };
    let cands = zone.iter().filter(|(i, _, _)| candidate(*i)).count();
    let Some(first) = zone.first().copied() else {
        return Screen::Unclear(
            "an Install is on the screen but not in the page's header (far from the title)".into(),
        );
    };
    if cands == 0 {
        return Screen::Unclear(
            "an Install is on the screen but not in the page's header (a list, an advertisement, or far from the title)".into(),
        );
    }
    if !candidate(first.0) {
        return Screen::Unclear(
            "another button comes before the Install in the page's header: not the page's own button".into(),
        );
    }
    if cands > 1 && !layout.primary_ids.iter().any(|s| first.1.id.ends_with(s)) {
        return Screen::Unclear(
            "several Install buttons in the page's header, the first not identified as the primary one".into(),
        );
    }
    let pick = first;
    let (_, n, l) = pick;
    if !valid_bounds(n.bounds) {
        return Screen::Unclear("the Install button's place on the screen is not valid".into());
    }
    Screen::Install(hit(n, l, title_text.as_deref().unwrap_or("")))
}

fn hit(n: &UiNode, label: &str, title: &str) -> Hit {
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
        title: title.to_owned(),
    }
}

/// The download's progress shown on the store's page (a "37%" node).
pub fn progress(nodes: &[UiNode]) -> Option<u8> {
    nodes
        .iter()
        .filter(|n| n.package == VENDING)
        .find_map(percent)
}

// ------------------------------------------------- which page is up (proof)

/// What the activity manager and the window manager say is in front.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Foreground {
    /// The resumed activity's package.
    pub resumed: Option<String>,
    /// The package `details?id=` of the resumed activity's intent.
    pub intent_id: Option<String>,
    /// The package of the window that has the focus.
    pub focus: Option<String>,
}

fn record_of(line: &str) -> Option<(String, String)> {
    let at = line.find("ActivityRecord{")? + "ActivityRecord{".len();
    let inner = &line[at..line[at..].find('}').map(|e| at + e)?];
    let mut w = inner.split_whitespace();
    let hash = w.next()?;
    let comp = w.find(|x| x.contains('/'))?;
    Some((hash.to_owned(), comp.split('/').next()?.to_owned()))
}

/// The resumed activity of `dumpsys activity activities`, and the package
/// of the `details?id=` its intent carries.
pub fn parse_resumed(text: &str) -> (Option<String>, Option<String>) {
    let lines: Vec<&str> = text.lines().collect();
    let resumed = |l: &str| {
        let t = l.trim_start();
        t.starts_with("mResumedActivity")
            || t.starts_with("topResumedActivity")
            || t.starts_with("ResumedActivity")
    };
    let pick = lines
        .iter()
        .filter(|l| l.trim_start().starts_with("topResumedActivity"))
        .find_map(|l| record_of(l))
        .or_else(|| {
            lines
                .iter()
                .filter(|l| resumed(l))
                .find_map(|l| record_of(l))
        });
    let Some((hash, pkg)) = pick else {
        return (None, None);
    };
    let marker = format!("ActivityRecord{{{hash} ");
    let mut id = None;
    for (n, l) in lines.iter().enumerate() {
        if !l.contains(&marker) || resumed(l) {
            continue;
        }
        // (the record's own block: up to the next record)
        for b in lines[n + 1..].iter().take(60) {
            if b.contains("ActivityRecord{") {
                break;
            }
            if let Some(at) = b.find("intent={") {
                let intent = &b[at..];
                let dat = intent
                    .split_whitespace()
                    .find_map(|w| w.strip_prefix("dat="))
                    .unwrap_or("");
                id = id_in_link(dat);
                break;
            }
        }
        break;
    }
    (Some(pkg), id)
}

/// The package of the focused window (`mCurrentFocus=Window{… u0 pkg/act}`).
pub fn parse_focus(text: &str) -> Option<String> {
    let l = text
        .lines()
        .find(|l| l.trim_start().starts_with("mCurrentFocus="))?;
    let inner = &l[l.find("Window{")? + 7..l.rfind('}')?];
    let comp = inner.split_whitespace().find(|w| w.contains('/'))?;
    Some(comp.split('/').next()?.to_owned())
}

/// Whether the screen is provably the details page of `package` in the
/// store: the store's activity resumed, its intent naming this package,
/// and the store's window focused. Err: what is missing.
pub fn page_proof(fg: &Foreground, package: &str) -> Result<(), String> {
    match fg.resumed.as_deref() {
        Some(VENDING) => {}
        Some(p) => return Err(format!("another app ({p}) is in front")),
        None => return Err("the front activity could not be read".into()),
    }
    match fg.intent_id.as_deref() {
        Some(id) if id == package => {}
        Some(id) => return Err(format!("the store shows another app's page ({id})")),
        None => return Err("the page's package could not be read from the store's intent".into()),
    }
    match fg.focus.as_deref() {
        Some(VENDING) => Ok(()),
        Some(p) => Err(format!("the focused window is {p}'s, not the store's")),
        None => Err("the focused window could not be read".into()),
    }
}

// --------------------------------------------------------------- redaction

/// A dump with what could name the account cut out, for a bug report:
/// every text or description with an `@`, and every text, description or
/// id of a node the tables call an account's (an avatar, "Google Account:
/// …"), is replaced by `<redacted>`. Best effort: look at it before it is
/// sent. Structure, classes, ids, bounds and labels stay.
pub fn redact(xml: &str) -> String {
    let layout = &LAYOUT;
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(i) = rest.find("<node") {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        // (the tag's end: the first `>` outside a quoted value)
        let mut end = tail.len();
        let mut q: Option<char> = None;
        for (k, c) in tail.char_indices() {
            match (q, c) {
                (None, '"' | '\'') => q = Some(c),
                (Some(x), c) if c == x => q = None,
                (None, '>') => {
                    end = k + 1;
                    break;
                }
                _ => {}
            }
        }
        out.push_str(&redact_tag(&tail[..end], layout));
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

fn redact_tag(tag: &str, layout: &Layout) -> String {
    // (the attributes, read as parse_dump does)
    let mut vals: Vec<(String, std::ops::Range<usize>)> = Vec::new();
    let b = tag.as_bytes();
    let mut p = 5;
    while p < b.len() {
        while p < b.len() && (b[p].is_ascii_whitespace() || b[p] == b'/' || b[p] == b'>') {
            p += 1;
        }
        let ks = p;
        while p < b.len() && b[p] != b'=' && b[p] != b'>' && b[p] != b'/' {
            p += 1;
        }
        if p >= b.len() || b[p] != b'=' {
            continue;
        }
        let key = tag[ks..p].trim().to_owned();
        p += 1;
        let Some(q) = b.get(p).copied().filter(|q| *q == b'"' || *q == b'\'') else {
            continue;
        };
        p += 1;
        let vs = p;
        while p < b.len() && b[p] != q {
            p += 1;
        }
        vals.push((key, vs..p.min(b.len())));
        p += 1;
    }
    let get = |k: &str| {
        vals.iter()
            .find(|(n, _)| n == k)
            .map(|(_, r)| unescape(&tag[r.clone()]))
            .unwrap_or_default()
    };
    let lower = |s: &str| s.to_lowercase();
    let account_node = {
        let all = format!(
            "{} {} {}",
            lower(&get("resource-id")),
            lower(&get("text")),
            lower(&get("content-desc"))
        );
        layout.account_words.iter().any(|w| all.contains(w))
    };
    let mut out = String::with_capacity(tag.len());
    let mut at = 0;
    for (k, r) in &vals {
        if k != "text" && k != "content-desc" {
            continue;
        }
        let v = unescape(&tag[r.clone()]);
        if account_node || v.contains('@') {
            out.push_str(&tag[at..r.start]);
            if !v.is_empty() {
                out.push_str("&lt;redacted&gt;");
            }
            at = r.end;
        }
    }
    out.push_str(&tag[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PKG: &str = "com.example.app";

    fn n(text: &str, clickable: bool) -> UiNode {
        UiNode {
            text: text.into(),
            package: VENDING.into(),
            class: "android.widget.Button".into(),
            clickable,
            enabled: true,
            bounds: (60, 360, 1020, 480),
            ..Default::default()
        }
    }

    fn title() -> UiNode {
        UiNode {
            text: PKG.into(),
            package: VENDING.into(),
            class: "android.widget.TextView".into(),
            id: "com.android.vending:id/title".into(),
            enabled: true,
            bounds: (200, 80, 900, 240),
            ..Default::default()
        }
    }

    /// The nodes under the page's title, classified for the page of PKG.
    fn cl(nodes: &[UiNode], after_tap: bool) -> Screen {
        let mut v = vec![title()];
        v.extend_from_slice(nodes);
        classify(&v, &Ctx::new(PKG, after_tap))
    }

    fn dlg(text: &str) -> UiNode {
        let mut c = n(text, true);
        c.id = "com.android.vending:id/positive".into();
        c.bounds = (600, 1300, 960, 1420);
        c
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
        assert_eq!(v[0].parent, None);
        assert!(parse_dump("garbage <node").len() <= 1);
        assert!(parse_dump("").is_empty());
    }

    #[test]
    fn dump_nesting_gives_parents() {
        let xml = "<hierarchy><node text=\"a\" bounds=\"[0,0][9,9]\"><node text=\"b\" bounds=\"[0,0][9,9]\"><node text=\"c\" bounds=\"[0,0][9,9]\" /></node><node text=\"d\" bounds=\"[0,0][9,9]\" /></node><node text=\"e\" bounds=\"[0,0][9,9]\" /></hierarchy>";
        let v = parse_dump(xml);
        let p: Vec<Option<usize>> = v.iter().map(|x| x.parent).collect();
        assert_eq!(p, vec![None, Some(0), Some(1), Some(0), None]);
    }

    #[test]
    fn install_is_exact_and_clickable() {
        // the decoys: a longer label, a text that is not a button
        assert_eq!(
            cl(&[n("Install on more devices", true)], false),
            Screen::Unclear("no Install button this program knows".into())
        );
        assert!(matches!(
            cl(&[n("Install", false)], false),
            Screen::Unclear(_)
        ));
        let s = cl(&[n("Install", true)], false);
        let Screen::Install(h) = s else {
            panic!("{s:?}")
        };
        assert_eq!(h.centre(), (540, 420));
        assert_eq!(h.title, PKG);
    }

    #[test]
    fn install_needs_a_title_beside_it() {
        let v = [n("Install", true)];
        assert!(matches!(
            classify(&v, &Ctx::new(PKG, false)),
            Screen::Unclear(_)
        ));
    }

    #[test]
    fn prices() {
        for p in [
            "€4.99",
            "$0.99",
            "4,99 €",
            "4,99 zł",
            "R$ 9,90",
            "¥160",
            "₩1,200",
            "Buy $2",
            "CHF 3.50",
            "12 kr",
            "Rp 15.000",
            "RM 4.90",
            "199 Ft",
            "29 kn",
            "5 лв",
        ] {
            assert!(looks_like_price(p), "{p}");
        }
        for p in ["Install", "10M+", "4.5", "12 MB", "Open"] {
            assert!(!looks_like_price(p), "{p}");
        }
        assert!(matches!(
            cl(&[n("€4.99", true)], false),
            Screen::Stop(Stop::Paid(_))
        ));
        // a price beside an Install: never pressed
        assert!(matches!(
            cl(&[n("Install", true), n("€4.99", true)], false),
            Screen::Stop(Stop::Paid(_))
        ));
    }

    #[test]
    fn states() {
        assert_eq!(
            cl(&[n("Open", true), n("Uninstall", true)], false),
            Screen::Stop(Stop::Installed)
        );
        assert_eq!(
            cl(&[n("Update", true), n("Uninstall", true)], false),
            Screen::Stop(Stop::Update)
        );
        assert_eq!(
            cl(
                &[n("Your device isn't compatible with this version.", false)],
                false
            ),
            Screen::Stop(Stop::Incompatible)
        );
        assert_eq!(
            cl(
                &[n("This item isn't available in your country.", false)],
                false
            ),
            Screen::Stop(Stop::Unavailable)
        );
        assert_eq!(cl(&[n("Sign in", true)], false), Screen::Stop(Stop::SignIn));
        assert_eq!(
            cl(
                &[n("Verify your age to continue", false), dlg("Continue")],
                true
            ),
            Screen::Stop(Stop::AgeGate)
        );
        assert_eq!(
            cl(&[n("Add a payment method", false), dlg("Continue")], true),
            Screen::Stop(Stop::PaymentSheet)
        );
        let mut k = n("", false);
        k.package = "com.android.systemui".into();
        k.id = "com.android.systemui:id/keyguard_host_view".into();
        assert_eq!(cl(&[k], false), Screen::Stop(Stop::Locked));
        let mut o = n("Home", false);
        o.package = "com.android.launcher3".into();
        assert!(matches!(
            classify(&[o], &Ctx::new(PKG, false)),
            Screen::Stop(Stop::Elsewhere(_))
        ));
    }

    #[test]
    fn confirm_only_after_tap_alone_and_in_a_dialog() {
        let c = [dlg("Got it")];
        assert!(matches!(cl(&c, false), Screen::Unclear(_)));
        assert!(matches!(cl(&c, true), Screen::Confirm(_)));
        // two such buttons: not safely identified
        let two = [dlg("Got it"), dlg("Continue")];
        assert!(matches!(cl(&two, true), Screen::Unclear(_)));
        // not in a dialog (a page's own button): not answered
        let page = [n("Got it", true)];
        assert!(matches!(cl(&page, true), Screen::Unclear(_)));
        // a place that is not valid (the status bar): not answered
        let mut bad = dlg("Got it");
        bad.bounds = (0, 0, 0, 0);
        assert!(matches!(cl(&[bad], true), Screen::Unclear(_)));
        // with a price or an Install on the screen: not a confirmation
        let with_price = [dlg("Continue"), n("€1.00", true)];
        assert!(matches!(cl(&with_price, true), Screen::Stop(Stop::Paid(_))));
        // the page changed since the tap
        let mut v = vec![title()];
        v.extend([dlg("Got it")]);
        let ctx = Ctx {
            title: Some("another title"),
            ..Ctx::new(PKG, true)
        };
        assert!(matches!(classify(&v, &ctx), Screen::Unclear(_)));
    }

    #[test]
    fn two_installs_are_never_guessed() {
        let mut a = n("Install", true);
        a.id = "com.android.vending:id/right_button".into();
        let mut b = n("Install", true);
        b.bounds = (60, 600, 1020, 720);
        // (one with the primary id in the header: that one)
        let Screen::Install(h) = cl(&[b.clone(), a.clone()], false) else {
            panic!()
        };
        assert_eq!(h.bounds.1, 360);
        // two without: no guess
        let mut a2 = a.clone();
        a2.id.clear();
        assert!(matches!(
            cl(&[a2.clone(), b.clone()], false),
            Screen::Unclear(_)
        ));
        // a second one far below the title is not in the header
        let mut far = b;
        far.bounds = (60, 2000, 1020, 2120);
        assert!(matches!(cl(&[a2, far], false), Screen::Install(_)));
    }

    #[test]
    fn an_install_in_a_carousel_or_beside_an_ad_marker_is_not_the_pages() {
        // a nested list: the page's own list, a carousel inside it
        let mut page = UiNode {
            package: VENDING.into(),
            class: "androidx.recyclerview.widget.RecyclerView".into(),
            enabled: true,
            bounds: (0, 0, 1080, 2400),
            ..Default::default()
        };
        page.parent = None;
        let mut car = page.clone();
        car.parent = Some(0);
        let mut btn = n("Install", true);
        btn.parent = Some(1);
        let v = vec![page, car, title_in(0), btn];
        assert!(matches!(
            classify(&v, &Ctx::new(PKG, false)),
            Screen::Unclear(_)
        ));
        // by the ids
        let mut b2 = n("Install", true);
        b2.id = "com.android.vending:id/similar_apps_install".into();
        assert!(matches!(cl(&[b2], false), Screen::Unclear(_)));
        // by a marker on the screen near it
        let mut ad = n("Sponsored", false);
        ad.bounds = (60, 300, 400, 350);
        assert!(matches!(
            cl(&[ad, n("Install", true)], false),
            Screen::Unclear(_)
        ));
    }

    fn title_in(parent: usize) -> UiNode {
        let mut t = title();
        t.parent = Some(parent);
        t
    }

    #[test]
    fn another_apps_page_is_never_the_one() {
        let mut t = title();
        t.text = "com.other.app".into();
        let v = vec![t, n("Install", true)];
        assert_eq!(
            classify(&v, &Ctx::new(PKG, false)),
            Screen::Stop(Stop::WrongPage("com.other.app".into()))
        );
        let mut link = n("", false);
        link.desc = "https://play.google.com/store/apps/details?id=com.other.app".into();
        assert!(matches!(
            cl(&[link, n("Install", true)], false),
            Screen::Stop(Stop::WrongPage(_))
        ));
    }

    #[test]
    fn the_front_page_is_proved_by_the_intent() {
        let act = "  mResumedActivity: ActivityRecord{1a2b3c u0 com.android.vending/.AssetBrowserActivity t12}\n\
            * Hist #0: ActivityRecord{1a2b3c u0 com.android.vending/.AssetBrowserActivity t12}\n\
              packageName=com.android.vending\n\
              intent={act=android.intent.action.VIEW dat=market://details?id=com.example.app flg=0x14000000 cmp=com.android.vending/.AssetBrowserActivity}\n\
            * Hist #1: ActivityRecord{ffff u0 com.other/.Main t3}\n  intent={act=MAIN dat=market://details?id=com.example.wrong}\n";
        let (pkg, id) = parse_resumed(act);
        assert_eq!(pkg.as_deref(), Some(VENDING));
        assert_eq!(id.as_deref(), Some(PKG));
        let focus = parse_focus(
            "  mCurrentFocus=Window{9f u0 com.android.vending/com.google.finsky.Main}\n",
        );
        assert_eq!(focus.as_deref(), Some(VENDING));
        let fg = Foreground {
            resumed: pkg,
            intent_id: id,
            focus,
        };
        assert!(page_proof(&fg, PKG).is_ok());
        assert!(page_proof(&fg, "com.example.app2").is_err());
        let mut other = fg.clone();
        other.focus = Some("com.android.systemui".into());
        assert!(page_proof(&other, PKG).is_err());
        other = fg.clone();
        other.intent_id = None;
        assert!(page_proof(&other, PKG).is_err());
        assert_eq!(parse_resumed("nothing"), (None, None));
        assert_eq!(parse_focus("mCurrentFocus=null\n"), None);
    }

    #[test]
    fn redaction_cuts_account_names_and_addresses() {
        let xml = "<hierarchy><node text=\"\" content-desc=\"Google Account: Jane Doe (jane.doe@example.com)\" resource-id=\"x:id/avatar\" bounds=\"[1,2][3,4]\" /><node text=\"Write to jane@x.org\" content-desc=\"\" resource-id=\"x:id/t\" bounds=\"[1,2][3,4]\" /><node text=\"Install\" resource-id=\"x:id/right_button\" clickable=\"true\" bounds=\"[1,2][30,40]\" /></hierarchy>";
        let r = redact(xml);
        assert!(
            !r.contains("Jane") && !r.contains('@') && !r.contains("jane"),
            "{r}"
        );
        assert!(r.contains("text=\"Install\"") && r.contains("right_button"));
        // (still a dump the parser reads)
        assert_eq!(parse_dump(&r).len(), 3);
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
