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
        ["alter bestätigen", "bestätige dein alter", "bestätigen sie ihr alter", "altersüberprüfung", "altersprüfung", "eltern*"];
        ["zahlungsmethode", "karte hinzufügen"]; ["zulassen", "bei verwendung der app"]),
    lang!("es"; ["instalar"]; ["abrir"]; ["desinstalar"]; ["actualizar"]; ["comprar", "suscribirse", "alquilar"];
        ["iniciar sesión", "acceder", "añadir cuenta"]; ["entendido", "continuar"];
        ["no es compatible", "incompatible"]; ["no está disponible en tu país", "no disponible en tu país", "elemento no encontrado"];
        ["verifica tu edad", "verificación de edad", "control parental", "padre*"];
        ["forma de pago", "método de pago", "añadir tarjeta"]; ["permitir", "mientras la app esté en uso"]),
    lang!("fr"; ["installer"]; ["ouvrir"]; ["désinstaller"]; ["mettre à jour"]; ["acheter", "s'abonner", "louer"];
        ["se connecter", "connexion", "ajouter un compte"]; ["compris", "continuer"];
        ["n'est pas compatible", "incompatible"]; ["pas disponible dans votre pays", "indisponible dans votre pays", "élément introuvable"];
        ["vérifiez votre âge", "vérification de l'âge", "contrôle parental", "parent*"];
        ["mode de paiement", "ajouter une carte"]; ["autoriser", "lorsque l'application est active"]),
    lang!("it"; ["installa"]; ["apri"]; ["disinstalla"]; ["aggiorna"]; ["acquista", "abbonati", "noleggia", "compra"];
        ["accedi", "aggiungi account"]; ["ok, capito", "capito", "continua"];
        ["non è compatibile", "incompatibile"]; ["non è disponibile nel tuo paese", "non disponibile nel tuo paese", "elemento non trovato"];
        ["verifica la tua età", "verifica dell'età", "controllo genitori", "genitore*"];
        ["metodo di pagamento", "aggiungi una carta"]; ["consenti", "mentre l'app è in uso"]),
    lang!("pt"; ["instalar"]; ["abrir"]; ["desinstalar"]; ["atualizar", "actualizar"]; ["comprar", "assinar", "alugar"];
        ["fazer login", "iniciar sessão", "entrar", "adicionar conta"]; ["entendi", "continuar", "percebi"];
        ["não é compatível", "incompatível"]; ["não está disponível no seu país", "indisponível no seu país", "item não encontrado"];
        ["confirme sua idade", "verificação de idade", "controle parental", "controlo parental", "confirme a sua idade"];
        ["forma de pagamento", "método de pagamento", "adicionar cartão"]; ["permitir", "enquanto o app está em uso"]),
    lang!("nl"; ["installeren"]; ["openen"]; ["deïnstalleren", "verwijderen"]; ["updaten", "bijwerken"]; ["kopen", "abonneren", "huren"];
        ["inloggen", "aanmelden", "account toevoegen"]; ["begrepen", "doorgaan"];
        ["niet compatibel", "incompatibel"]; ["niet beschikbaar in je land", "niet beschikbaar in uw land", "item niet gevonden"];
        ["verifieer je leeftijd", "leeftijdsverificatie", "ouderlijk toezicht", "ouder*"];
        ["betaalmethode", "kaart toevoegen"]; ["toestaan", "tijdens gebruik van de app"]),
    lang!("pl"; ["zainstaluj"]; ["otwórz"]; ["odinstaluj"]; ["zaktualizuj", "aktualizuj"]; ["kup", "subskrybuj", "wypożycz"];
        ["zaloguj się", "zaloguj", "dodaj konto"]; ["rozumiem", "dalej", "kontynuuj"];
        ["nie jest zgodn*", "niezgodn*"]; ["niedostępn*", "nie znaleziono"];
        ["zweryfikuj swój wiek", "weryfikacja wieku", "kontrola rodzicielska", "rodzic*"];
        ["metodę płatności", "metoda płatności", "dodaj kartę"]; ["zezwól", "podczas korzystania z aplikacji"]),
    lang!("sv"; ["installera"]; ["öppna"]; ["avinstallera"]; ["uppdatera"]; ["köp", "prenumerera", "hyr"];
        ["logga in", "lägg till konto"]; ["uppfattat", "fortsätt"];
        ["inte kompatibel", "inkompatibel"]; ["inte tillgänglig i ditt land", "objektet hittades inte"];
        ["bekräfta din ålder", "åldersverifiering", "föräldrakontroll", "förälder*"];
        ["betalningsmetod", "lägg till kort"]; ["tillåt", "när appen används"]),
    lang!("nb"; ["installer"]; ["åpne"]; ["avinstaller"]; ["oppdater"]; ["kjøp", "abonner", "lei"];
        ["logg på", "logg inn", "legg til konto"]; ["greit", "fortsett", "forstått"];
        ["ikke kompatibel", "inkompatibel"]; ["ikke tilgjengelig i landet ditt", "fant ikke elementet"];
        ["bekreft alderen", "aldersbekreftelse", "foreldrekontroll", "forelder*"];
        ["betalingsmetode", "legg til kort"]; ["tillat", "når appen er i bruk"]),
    lang!("ru"; ["установить"]; ["открыть"]; ["удалить"]; ["обновить"]; ["купить", "подписаться", "взять напрокат"];
        ["войти", "добавить аккаунт"]; ["понятно", "продолжить", "далее"];
        ["не поддерживается", "несовместим*"]; ["недоступн*", "не найден*"];
        ["подтвердите возраст", "проверка возраста", "родительск*"];
        ["способ оплаты", "добавить карту"]; ["разрешить", "при использовании приложения"]),
    lang!("tr"; ["yükle"]; ["aç"]; ["kaldır"]; ["güncelle"]; ["satın al", "abone ol", "kirala"];
        ["oturum aç", "giriş yap", "hesap ekle"]; ["anladım", "devam", "tamam, anladım"];
        ["uyumlu değil", "uyumsuz"]; ["ülkenizde kullanılamıyor", "ülkenizde mevcut değil", "öğe bulunamadı"];
        ["yaşınızı doğrulayın", "yaş doğrulama", "ebeveyn*"];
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
        ["несумісн*"]; ["недоступн*", "не знайдено"];
        ["підтвердьте вік", "перевірка віку", "батьківськ*"];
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

/// A character that is part of a word (letters, digits, the combining
/// marks of the scripts that use them).
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric()
        || matches!(c as u32, 0x0300..=0x036F | 0x064B..=0x065F | 0x0670 | 0x0900..=0x0DFF)
}

/// Scripts written without spaces between words (a phrase in them is a
/// plain substring).
fn unspaced(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(c as u32,
            0x0E00..=0x0E7F | 0x3040..=0x30FF | 0x3400..=0x9FFF | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF | 0xFF00..=0xFFEF)
    })
}

/// Whether the folded `text` holds the folded `phrase` as WHOLE WORDS: no
/// letter right before it, none right after it ("parent" is not in
/// "Transparent" or "Apparently"). A phrase ending in `*` is a stem: it
/// must start a word but may go on ("rodzic*" is in "rodzicielska").
/// Phrases in scripts without spaces are plain substrings.
pub fn has_phrase(text: &str, phrase: &str) -> bool {
    let (core, stem) = match phrase.strip_suffix('*') {
        Some(c) => (c, true),
        None => (phrase, false),
    };
    if core.is_empty() {
        return false;
    }
    let loose = unspaced(core);
    let mut from = 0;
    while let Some(i) = text[from..].find(core) {
        let at = from + i;
        let end = at + core.len();
        let before = loose
            || text[..at]
                .chars()
                .next_back()
                .is_none_or(|c| !is_word_char(c));
        let after = loose || stem || text[end..].chars().next().is_none_or(|c| !is_word_char(c));
        if before && after {
            return true;
        }
        from = at + core.chars().next().map_or(1, char::len_utf8);
    }
    false
}

fn part_of(text: &str, phrases: &[&str]) -> bool {
    phrases.iter().any(|p| has_phrase(text, &fold(p)))
}

fn any_lang(f: impl Fn(&Lang) -> bool) -> bool {
    LANGS.iter().any(f)
}

/// Whether `label` (folded) is exactly the free Install button's.
pub fn is_install_label(label: &str) -> bool {
    any_lang(|l| label_in(label, l.install))
}

/// Currency signs: next to a number, before or after it.
const CURRENCY_CHARS: &[char] = &[
    '$', '€', '£', '¥', '₩', '₺', '₽', '₹', '₪', '₫', '₴', '₦', '฿', '₱', '₡', '₸', '₼', '₾', '﷼',
    '＄', '￥', '￡', '￦',
];
/// CJK currency units: only straight after the digits (`100元`, `5円`,
/// `3,000원`), never a lone character in running text (`元気`, `원래`).
const CJK_UNITS: &[char] = &['円', '元', '원'];
/// Words and codes that are currencies in any case.
const LENIENT_WORDS: &[&str] = &[
    "usd",
    "eur",
    "gbp",
    "chf",
    "pln",
    "sek",
    "nok",
    "dkk",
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
    "kn",
    "лв",
    "lei",
    "грн",
    "₫",
    "บาท",
];
/// Codes that are also words or names: a currency only when written with a
/// capital ("199 Ft", "PHP 5"), never as plain "ft", "php", "ron".
const CAPITAL_WORDS: &[&str] = &[
    "ft", "php", "ron", "sar", "cad", "aud", "aed", "thb", "idr", "mxn", "nzd", "sgd", "hkd",
    "twd", "vnd", "czk", "huf", "bgn", "uah", "ils", "zar", "egp", "qar", "kwd", "bhd", "omr",
];
/// Codes that are ordinary words ("Try", "Din"): only in capitals ("TRY 5").
const UPPER_ONLY_WORDS: &[&str] = &["try", "din"];
/// Arabic abbreviations, compared without their dots.
const ARABIC_CODES: &[&str] = &["رس", "دإ", "جم", "رق", "دك", "ريال", "درهم"];

fn is_number_char(c: char) -> bool {
    c.is_numeric()
}

/// A word the text writes next to a number is a currency's name or code.
/// `tok` is the run of letters (and `$`, `.`) beside the number.
fn currency_word(tok: &[char]) -> bool {
    let raw: String = tok.iter().collect();
    let t = raw.trim_matches('.');
    if t.is_empty() {
        return false;
    }
    let lower = t.to_lowercase();
    let has_upper = t.chars().any(char::is_uppercase);
    let has_lower = t.chars().any(char::is_lowercase);
    if UPPER_ONLY_WORDS.contains(&lower.as_str()) {
        return has_upper && !has_lower;
    }
    if CAPITAL_WORDS.contains(&lower.as_str()) {
        return has_upper;
    }
    if LENIENT_WORDS.contains(&lower.as_str()) {
        return true;
    }
    let bare: String = lower.chars().filter(|c| *c != '.').collect();
    ARABIC_CODES.contains(&bare.as_str())
}

fn token_char(c: char) -> bool {
    c.is_alphabetic() || c == '$' || c == '.'
}

/// A currency sign or word right before the number that starts at `start`
/// (any white space between, no-break ones too).
fn currency_before(cs: &[char], start: usize) -> bool {
    let mut k = start;
    while k > 0 && cs[k - 1].is_whitespace() {
        k -= 1;
    }
    if k == 0 {
        return false;
    }
    if CURRENCY_CHARS.contains(&cs[k - 1]) {
        return true;
    }
    let mut m = k;
    while m > 0 && token_char(cs[m - 1]) {
        m -= 1;
    }
    currency_word(&cs[m..k])
}

/// A currency sign or word right after the number that ends before `end`.
fn currency_after(cs: &[char], end: usize) -> bool {
    let mut k = end;
    while k < cs.len() && cs[k].is_whitespace() {
        k += 1;
    }
    let attached = k == end;
    let Some(&c) = cs.get(k) else {
        return false;
    };
    if CURRENCY_CHARS.contains(&c) || (attached && CJK_UNITS.contains(&c)) {
        return true;
    }
    let mut m = k;
    while m < cs.len() && token_char(cs[m]) {
        m += 1;
    }
    currency_word(&cs[k..m])
}

/// A text with a number and a currency sign or code beside it (before or
/// after, with or without spaces, no-break ones too; digits of any script),
/// or a buy word and a digit ("US$4.99/month after the free trial").
pub fn has_price(text: &str) -> bool {
    let cs: Vec<char> = text.chars().collect();
    if !cs.iter().copied().any(is_number_char) {
        return false;
    }
    let l = fold(text);
    if any_lang(|g| g.buy.iter().any(|b| has_phrase(&l, &fold(b)))) {
        return true;
    }
    let mut i = 0;
    while i < cs.len() {
        if !is_number_char(cs[i]) {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < cs.len()
            && (is_number_char(cs[j])
                || (matches!(cs[j], '.' | ',' | '٫' | '٬' | '\'' | '’')
                    && cs.get(j + 1).copied().is_some_and(is_number_char)))
        {
            j += 1;
        }
        if currency_before(&cs, i) || currency_after(&cs, j) {
            return true;
        }
        i = j;
    }
    false
}

/// A label that asks for money: short, with a digit and a currency sign or
/// code (or a buy word).
pub fn looks_like_price(label: &str) -> bool {
    !label.is_empty() && label.chars().count() <= 40 && has_price(label)
}

/// Words of money, in all the languages (stems end in `*`): a trial, a
/// subscription, a period's price, a purchase. A sheet that shows one is
/// never confirmed.
const MONEY_WORDS: &[&str] = &[
    // en
    "trial",
    "subscription",
    "subscribe",
    "per month",
    "per year",
    "a month",
    "a year",
    "/month",
    "/year",
    "monthly",
    "yearly",
    "annual",
    "billed",
    "billing",
    "renews",
    "renewal",
    "premium",
    "play pass",
    "purchase*",
    "price",
    "pay",
    "payment",
    "charged",
    "charge",
    "free for",
    "cancel anytime",
    "then",
    // de
    "testversion",
    "testzeitraum",
    "probeabo",
    "abo",
    "abonnement",
    "abonnieren",
    "pro monat",
    "pro jahr",
    "monatlich",
    "jährlich",
    "abgerechnet",
    "zahlung*",
    "kauf*",
    "preis",
    "kostenlos testen",
    "danach",
    // es
    "prueba",
    "suscripción",
    "suscribirse",
    "al mes",
    "al año",
    "mensual",
    "anual",
    "compra*",
    "precio",
    "después",
    "pago",
    // fr
    "essai",
    "abonnement",
    "abonner",
    "par mois",
    "par an",
    "mensuel",
    "annuel",
    "achat*",
    "prix",
    "ensuite",
    "paiement",
    "facturé",
    // it
    "prova",
    "abbonamento",
    "abbonati",
    "al mese",
    "all'anno",
    "mensile",
    "annuale",
    "acquisto",
    "prezzo",
    "poi",
    "pagamento",
    // pt
    "teste",
    "assinatura",
    "assinar",
    "por mês",
    "por ano",
    "mensal",
    "compra*",
    "preço",
    "depois",
    "pagamento",
    // nl
    "proefperiode",
    "abonnement",
    "abonneren",
    "per maand",
    "per jaar",
    "maandelijks",
    "jaarlijks",
    "aankoop",
    "prijs",
    "daarna",
    "betaling",
    // pl
    "okres próbny",
    "subskrypcj*",
    "subskrybuj",
    "miesięcznie",
    "rocznie",
    "zakup*",
    "cena",
    "ceny",
    "płatność",
    "płatności",
    "następnie",
    // sv
    "provperiod",
    "prenumeration",
    "prenumerera",
    "per månad",
    "per år",
    "köp*",
    "pris",
    "därefter",
    "betalning",
    // nb
    "prøveperiode",
    "abonnement",
    "abonner",
    "per måned",
    "kjøp*",
    "pris",
    "deretter",
    "betaling",
    // ru
    "пробн*",
    "подписк*",
    "в месяц",
    "в год",
    "покупк*",
    "цена",
    "оплат*",
    "затем",
    // tr
    "deneme",
    "abonelik",
    "aylık",
    "yıllık",
    "satın alma",
    "fiyat",
    "ödeme",
    "sonra",
    // ja
    "無料トライアル",
    "トライアル",
    "定期購入",
    "月額",
    "年額",
    "購入",
    "価格",
    "お支払い",
    "料金",
    "その後",
    // ko
    "무료 체험",
    "체험",
    "구독",
    "매월",
    "매년",
    "월간",
    "연간",
    "구매",
    "결제",
    "가격",
    // zh
    "试用",
    "試用",
    "订阅",
    "訂閱",
    "每月",
    "每年",
    "月费",
    "年费",
    "购买",
    "購買",
    "价格",
    "價格",
    "付款",
    "支付",
    "之后",
    "之後",
    // id
    "uji coba",
    "langganan",
    "per bulan",
    "per tahun",
    "pembelian",
    "harga",
    "pembayaran",
    "kemudian",
    // vi
    "dùng thử",
    "đăng ký",
    "mỗi tháng",
    "mỗi năm",
    "mua",
    "giá",
    "thanh toán",
    "sau đó",
    // uk
    "пробн*",
    "підписк*",
    "на місяць",
    "на рік",
    "покупк*",
    "ціна",
    "оплат*",
    "потім",
    // cs
    "zkušební",
    "předplatné",
    "měsíčně",
    "ročně",
    "nákup",
    "cena",
    "platb*",
    "poté",
    // th
    "ทดลองใช้",
    "สมัครสมาชิก",
    "ต่อเดือน",
    "ต่อปี",
    "ซื้อ",
    "ราคา",
    "ชำระเงิน",
    "หลังจากนั้น",
    // hi
    "ट्रायल",
    "सदस्यता",
    "प्रति माह",
    "प्रति वर्ष",
    "खरीद*",
    "कीमत",
    "भुगतान",
    // ar
    "تجريبي",
    "اشتراك",
    "شهريا",
    "سنويا",
    "شراء",
    "السعر",
    "الدفع",
];

/// Whether a (folded) text names money by word: a trial, a subscription,
/// a price, a purchase, a payment.
pub fn has_money_word(folded: &str) -> bool {
    MONEY_WORDS.iter().any(|w| has_phrase(folded, &fold(w)))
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
            // (money, in any text of the screen - clickable or not - or in
            // a word of a trial, subscription or price on the sheet itself:
            // a sheet that is not a plain "Got it" is never confirmed)
            if nodes.iter().any(|n| texts_of(n).any(|t| has_price(&t))) {
                return Screen::Stop(Stop::Paid("a price on the screen".into()));
            }
            if sheet_scope(nodes, *i, layout)
                .into_iter()
                .any(|k| texts_of(&nodes[k]).any(|t| has_money_word(&t)))
            {
                return Screen::Stop(Stop::Paid(
                    "a trial, a subscription or a price on the sheet".into(),
                ));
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

/// The nodes that make the sheet around the button `i`: the descendants of
/// its dialog container when the dump nests (all the texts in it, clickable
/// or not), else (a flat dump) the store's nodes in a band of the screen
/// around the button.
fn sheet_scope(nodes: &[UiNode], i: usize, layout: &Layout) -> Vec<usize> {
    let root = ancestors(nodes, i)
        .into_iter()
        .rfind(|a| has_word(&nodes[*a].id, layout.dialog_id_words));
    if let Some(r) = root {
        return (0..nodes.len())
            .filter(|k| *k == r || ancestors(nodes, *k).contains(&r))
            .collect();
    }
    let b = nodes[i].bounds;
    (0..nodes.len())
        .filter(|k| {
            let n = &nodes[*k];
            n.package == VENDING && n.bounds.3 >= b.1 - 500 && n.bounds.1 <= b.3 + 200
        })
        .collect()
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
    /// The Android user the resumed activity runs as.
    pub resumed_user: Option<u32>,
    /// The package `details?id=` of the resumed activity's intent.
    pub intent_id: Option<String>,
    /// The package of the window that has the focus.
    pub focus: Option<String>,
    /// The Android user of the focused window.
    pub focus_user: Option<u32>,
    /// Why something could not be read (an ambiguous or unknown format):
    /// then there is no proof.
    pub unreadable: Option<String>,
}

/// One `ActivityRecord{hash u0 pkg/.Activity t12}`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Rec {
    hash: String,
    user: Option<u32>,
    pkg: String,
}

/// The `uN` token of a record or window: the user id.
fn user_token(w: &str) -> Option<u32> {
    w.strip_prefix('u')
        .filter(|d| !d.is_empty() && d.bytes().all(|c| c.is_ascii_digit()))
        .and_then(|d| d.parse().ok())
}

fn record_of(line: &str) -> Option<Rec> {
    let at = line.find("ActivityRecord{")? + "ActivityRecord{".len();
    let inner = &line[at..line[at..].find('}').map(|e| at + e)?];
    let mut w = inner.split_whitespace();
    let hash = w.next()?.to_owned();
    let rest: Vec<&str> = w.collect();
    let user = rest.iter().find_map(|x| user_token(x));
    let comp = rest.iter().find(|x| x.contains('/'))?;
    Some(Rec {
        hash,
        user,
        pkg: comp.split('/').next()?.to_owned(),
    })
}

/// What `dumpsys activity activities` says of the front.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resumed {
    pub pkg: String,
    pub user: Option<u32>,
    /// The package of the `details?id=` in the record's intent.
    pub intent_id: Option<String>,
}

/// The package a `dat=` of an intent names (market:// or https Play
/// link), None for anything else.
fn dat_id(intent: &str) -> Option<String> {
    let dat = intent
        .split(|c: char| c.is_whitespace())
        .find_map(|w| w.strip_prefix("dat="))?;
    id_in_link(dat.trim_end_matches(['}', ',']))
}

/// The resumed activity of `dumpsys activity activities` (Android 10 to 15
/// shapes: `mResumedActivity:`, `topResumedActivity=`, `ResumedActivity:`
/// per display) and the package its intent names. Err: why it can not be
/// said - more than one resumed activity (several displays, split screen)
/// or none, conflicting intents. Never a guess: Err means no proof.
pub fn parse_resumed_full(text: &str) -> Result<Resumed, String> {
    let lines: Vec<&str> = text.lines().collect();
    let starts = |l: &str, p: &str| l.trim_start().starts_with(p);
    let tops: Vec<Rec> = lines
        .iter()
        .filter(|l| starts(l, "topResumedActivity"))
        .filter_map(|l| record_of(l))
        .collect();
    let others: Vec<Rec> = lines
        .iter()
        .filter(|l| starts(l, "mResumedActivity") || starts(l, "ResumedActivity"))
        .filter_map(|l| record_of(l))
        .collect();
    let distinct = |v: &[Rec]| {
        let mut h: Vec<&str> = v.iter().map(|r| r.hash.as_str()).collect();
        h.sort_unstable();
        h.dedup();
        h.len()
    };
    let pick = match (distinct(&tops), distinct(&others)) {
        (1, _) => tops[0].clone(),
        (0, 1) => others[0].clone(),
        (0, 0) => return Err("no resumed activity in the dump".into()),
        (0, _) => {
            return Err("several resumed activities (more than one display or window)".into());
        }
        _ => return Err("several top resumed activities".into()),
    };
    // (a record's own block: the lines after its mention, up to the next
    // record; the summary lines of the resumed activity are no block)
    let marker = format!("ActivityRecord{{{} ", pick.hash);
    let mut ids: Vec<Option<String>> = Vec::new();
    for (n, l) in lines.iter().enumerate() {
        if !l.contains(&marker)
            || starts(l, "topResumedActivity")
            || starts(l, "mResumedActivity")
            || starts(l, "ResumedActivity")
            || starts(l, "mFocusedApp")
            || starts(l, "mLastPaused")
        {
            continue;
        }
        for b in lines[n + 1..].iter().take(80) {
            if b.contains("ActivityRecord{") {
                break;
            }
            if let Some(at) = b.find("intent=") {
                ids.push(dat_id(&b[at..]));
                break;
            }
        }
    }
    ids.sort();
    ids.dedup();
    let intent_id = match ids.as_slice() {
        [] => None,
        [one] => one.clone(),
        _ => return Err("the resumed record shows conflicting intents".into()),
    };
    Ok(Resumed {
        pkg: pick.pkg,
        user: pick.user,
        intent_id,
    })
}

/// [`parse_resumed_full`] as (package, intent's package); (None, None) when
/// it can not be said.
pub fn parse_resumed(text: &str) -> (Option<String>, Option<String>) {
    match parse_resumed_full(text) {
        Ok(r) => (Some(r.pkg), r.intent_id),
        Err(_) => (None, None),
    }
}

/// The focused window of `dumpsys window windows` (`mCurrentFocus=Window{…
/// u0 pkg/act}`): (user, package). Every non-null `mCurrentFocus` line must
/// name the same window (several displays with different focus: Err).
pub fn parse_focus_full(text: &str) -> Result<(Option<u32>, String), String> {
    let mut found: Vec<(Option<u32>, String, String)> = Vec::new();
    for l in text.lines() {
        let t = l.trim_start();
        let Some(rest) = t.strip_prefix("mCurrentFocus=") else {
            continue;
        };
        let Some(open) = rest.find("Window{") else {
            continue; // (null)
        };
        let inner = &rest[open + 7..];
        let Some(end) = inner.rfind('}') else {
            return Err("a focus line that can not be read".into());
        };
        let words: Vec<&str> = inner[..end].split_whitespace().skip(1).collect();
        let user = words.iter().find_map(|w| user_token(w));
        let name: Vec<&str> = words
            .iter()
            .copied()
            .filter(|w| user_token(w).is_none())
            .collect();
        let comp = name
            .iter()
            .find(|w| w.contains('/'))
            .copied()
            .or_else(|| name.last().copied());
        let Some(comp) = comp else {
            return Err("a focus line without a window name".into());
        };
        let pkg = comp.split('/').next().unwrap_or(comp).to_owned();
        found.push((user, pkg, comp.to_owned()));
    }
    found.sort();
    found.dedup();
    match found.as_slice() {
        [] => Err("no focused window".into()),
        [(u, p, _)] => Ok((*u, p.clone())),
        _ => Err("several windows have the focus (more than one display)".into()),
    }
}

/// [`parse_focus_full`]'s package.
pub fn parse_focus(text: &str) -> Option<String> {
    parse_focus_full(text).ok().map(|(_, p)| p)
}

/// Whether the screen is provably the details page of `package` in the
/// store: the store's activity resumed, its intent naming this package,
/// and the store's window focused. Err: what is missing.
pub fn page_proof(fg: &Foreground, package: &str) -> Result<(), String> {
    page_proof_for(fg, package, None)
}

/// [`page_proof`] for the phone's current user: the activity and the
/// window must run as this user (a work profile's store is not the one
/// whose screen is dumped and whose install lands in the user's list).
pub fn page_proof_for(fg: &Foreground, package: &str, user: Option<u32>) -> Result<(), String> {
    if let Some(why) = &fg.unreadable {
        return Err(why.clone());
    }
    match fg.resumed.as_deref() {
        Some(VENDING) => {}
        Some(p) => return Err(format!("another app ({p}) is in front")),
        None => return Err("the front activity could not be read".into()),
    }
    if let Some(u) = user
        && (fg.resumed_user != Some(u) || fg.focus_user != Some(u))
    {
        return Err(format!(
            "the store in front does not run as the phone's current user {u}"
        ));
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

/// The attributes of a node a saved dump keeps: structure, class, ids,
/// bounds and flags. Everything else (text, content-desc, hint, tooltip,
/// any attribute not named here) is dropped.
const KEEP_ATTRS: &[&str] = &[
    "index",
    "resource-id",
    "class",
    "package",
    "checkable",
    "checked",
    "clickable",
    "enabled",
    "focusable",
    "focused",
    "scrollable",
    "long-clickable",
    "password",
    "selected",
    "bounds",
    "drawing-order",
    "visible-to-user",
    "important",
    "display-id",
];

/// Whether a text is exactly one of buddy's own labels (a button word, a
/// sheet phrase, an ad marker of any table language) or a progress
/// percentage: the only texts a saved dump keeps.
fn known_label(text: &str) -> bool {
    let f = fold(text);
    if f.is_empty() {
        return false;
    }
    let n = UiNode {
        text: text.to_owned(),
        ..Default::default()
    };
    if percent(&n).is_some() {
        return true;
    }
    let same = |w: &&str| fold(w.trim_end_matches('*')) == f;
    LAYOUT.ad_labels.iter().any(same)
        || any_lang(|g| {
            [
                g.install,
                g.open,
                g.uninstall,
                g.update,
                g.buy,
                g.sign_in,
                g.confirm,
                g.incompatible,
                g.unavailable,
                g.age,
                g.payment,
                g.allow,
            ]
            .iter()
            .any(|t| t.iter().any(same))
        })
}

/// A dump made safe to keep and send in a bug report, by allow-list: the
/// structure (nesting, class, package, resource id, bounds, flags) stays;
/// EVERY text and content-description is replaced by `<redacted>` unless
/// it is exactly one of buddy's own labels (Install, Open, ... of the
/// tables) or a progress percentage; every attribute the list does not
/// name is dropped, and so is everything outside the nodes. Nothing of an
/// account, a payment sheet, a notification or a widget can stay, because
/// nothing is kept that is not on the list. It is still the SHAPE of a
/// screen (and the package names of what is on it): read it before it is
/// sent.
pub fn redact(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len() / 2);
    out.push_str("<?xml version='1.0' encoding='UTF-8' standalone='yes' ?>\n");
    let mut rest = xml;
    while let Some(i) = rest.find('<') {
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
        let tag = &tail[..end];
        if tag.starts_with("<node") && tag[5..].starts_with([' ', '\t', '\n', '/', '>']) {
            out.push_str(&redact_tag(tag));
            out.push('\n');
        } else if tag.starts_with("</node") {
            out.push_str("</node>\n");
        } else if tag.starts_with("<hierarchy") {
            let rot = attrs_of(tag)
                .into_iter()
                .find(|(k, _)| k == "rotation")
                .map(|(_, v)| v)
                .filter(|v| v.len() <= 2 && v.bytes().all(|c| c.is_ascii_digit()));
            match rot {
                Some(r) => out.push_str(&format!("<hierarchy rotation=\"{r}\">\n")),
                None => out.push_str("<hierarchy>\n"),
            }
        } else if tag.starts_with("</hierarchy") {
            out.push_str("</hierarchy>\n");
        }
        rest = &tail[end..];
    }
    out
}

/// The attributes of a tag, unescaped, in order.
fn attrs_of(tag: &str) -> Vec<(String, String)> {
    let b = tag.as_bytes();
    let mut vals = Vec::new();
    let mut p = 1;
    // (past the tag's name)
    while p < b.len() && !b[p].is_ascii_whitespace() && b[p] != b'/' && b[p] != b'>' {
        p += 1;
    }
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
        vals.push((key, unescape(&tag[vs..p.min(b.len())])));
        p += 1;
    }
    vals
}

fn xml_escape(v: &str) -> String {
    let mut o = String::with_capacity(v.len());
    for c in v.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            c if c.is_control() => {}
            c => o.push(c),
        }
    }
    o
}

fn redact_tag(tag: &str) -> String {
    let mut out = String::from("<node");
    for (k, v) in attrs_of(tag) {
        let shown = if k == "text" || k == "content-desc" {
            if v.is_empty() || known_label(&v) {
                v
            } else {
                "<redacted>".to_owned()
            }
        } else if KEEP_ATTRS.contains(&k.as_str()) {
            v
        } else {
            continue;
        };
        out.push_str(&format!(" {k}=\"{}\"", xml_escape(&shown)));
    }
    out.push_str(if tag.trim_end().ends_with("/>") {
        " />"
    } else {
        ">"
    });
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
            ..Default::default()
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

    /// A dump with an account, a payment sheet, a notification and a widget.
    const BUSY_DUMP: &str = "<?xml version='1.0' encoding='UTF-8' standalone='yes' ?>\n<hierarchy rotation=\"0\">\n\
<node index=\"0\" text=\"\" resource-id=\"\" class=\"android.widget.FrameLayout\" package=\"com.android.systemui\" content-desc=\"\" clickable=\"false\" enabled=\"true\" bounds=\"[0,0][1080,2400]\">\n\
<node index=\"0\" text=\"New message from Bob: the safe code is 4711\" resource-id=\"com.android.systemui:id/notification_text\" class=\"android.widget.TextView\" package=\"com.android.systemui\" content-desc=\"\" bounds=\"[0,100][1080,200]\" />\n\
</node>\n\
<node index=\"1\" text=\"Meeting with Alice at 10:00, room 7\" resource-id=\"com.android.launcher3:id/widget_calendar\" class=\"android.widget.TextView\" package=\"com.android.launcher3\" content-desc=\"Calendar widget: dentist 15:30\" clickable=\"true\" bounds=\"[0,300][1080,400]\" />\n\
<node index=\"2\" text=\"\" resource-id=\"com.android.vending:id/avatar\" class=\"android.widget.ImageView\" package=\"com.android.vending\" content-desc=\"Google Account: Jane Doe (jane.doe@example.com)\" bounds=\"[900,60][1040,200]\" />\n\
<node index=\"3\" text=\"Jane Doe\" resource-id=\"com.android.vending:id/name\" class=\"android.widget.TextView\" package=\"com.android.vending\" content-desc=\"\" bounds=\"[100,60][800,120]\" />\n\
<node index=\"4\" text=\"Visa **** 4242 - Jane Doe\" resource-id=\"com.android.vending:id/payment_row\" class=\"android.widget.TextView\" package=\"com.android.vending\" content-desc=\"\" bounds=\"[100,700][900,780]\" />\n\
<node index=\"5\" text=\"Billing address: 12 Main Street, Springfield\" resource-id=\"\" class=\"android.widget.TextView\" package=\"com.android.vending\" content-desc=\"\" bounds=\"[100,800][900,880]\" />\n\
<node index=\"6\" text=\"Gift card balance 25,00 EUR\" resource-id=\"\" class=\"android.widget.TextView\" package=\"com.android.vending\" content-desc=\"\" bounds=\"[100,900][900,980]\" />\n\
<node index=\"7\" text=\"Install\" resource-id=\"com.android.vending:id/right_button\" class=\"android.widget.Button\" package=\"com.android.vending\" content-desc=\"\" clickable=\"true\" enabled=\"true\" bounds=\"[60,420][1020,540]\" hint=\"Jane's hint\" />\n\
<node index=\"8\" text=\"Installieren\" resource-id=\"\" class=\"android.widget.Button\" package=\"com.android.vending\" content-desc=\"\" clickable=\"true\" bounds=\"[1,2][3,4]\" />\n\
<node index=\"9\" text=\"37%\" resource-id=\"\" class=\"android.widget.TextView\" package=\"com.android.vending\" content-desc=\"\" bounds=\"[1,2][3,4]\" />\n\
</hierarchy>";

    #[test]
    fn redaction_keeps_only_buddys_own_labels() {
        let r = redact(BUSY_DUMP);
        for secret in [
            "Bob",
            "4711",
            "Alice",
            "dentist",
            "Jane",
            "Doe",
            "jane",
            "@example",
            "Visa",
            "4242",
            "Main Street",
            "Springfield",
            "Gift card",
            "25,00",
            "hint",
            "Meeting",
            "message",
        ] {
            assert!(!r.contains(secret), "{secret} survived: {r}");
        }
        // (the structure, ids, classes, packages, bounds and flags stay)
        for kept in [
            "com.android.vending:id/right_button",
            "android.widget.Button",
            "bounds=\"[60,420][1020,540]\"",
            "clickable=\"true\"",
            "package=\"com.android.launcher3\"",
            "resource-id=\"com.android.systemui:id/notification_text\"",
        ] {
            assert!(r.contains(kept), "{kept} lost: {r}");
        }
        // (buddy's own labels - English and German here - and a percentage)
        assert!(r.contains("text=\"Install\"") && r.contains("text=\"Installieren\""));
        assert!(r.contains("text=\"37%\""));
        // (every other text is the placeholder)
        assert!(r.contains("text=\"&lt;redacted&gt;\""));
        // (still a dump the parser reads, with the same nodes)
        let (a, b) = (parse_dump(BUSY_DUMP), parse_dump(&r));
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(&b) {
            assert_eq!(
                (&x.id, &x.class, x.bounds, x.clickable),
                (&y.id, &y.class, y.bounds, y.clickable)
            );
        }
        // (a text of the buttons' words inside a longer sentence is not kept)
        let long = "<node text=\"Install this to see Jane's photos\" bounds=\"[1,2][3,4]\" />";
        assert!(!redact(long).contains("Jane"));
        // (junk outside the nodes is dropped)
        let junk = "secret outside<!-- Jane --><node text=\"x\" bounds=\"[1,2][3,4]\"/>tail Jane";
        assert!(!redact(junk).contains("Jane") && !redact(junk).contains("secret"));
    }

    #[test]
    fn phrases_are_whole_words() {
        assert!(!has_phrase("transparent background", "parent"));
        assert!(!has_phrase("apparently fine", "parent"));
        assert!(has_phrase("ask a parent", "parent"));
        assert!(has_phrase("ask a parent.", "parent"));
        // (a stem starts a word and goes on)
        assert!(has_phrase("kontrola rodzicielska", "rodzic*"));
        assert!(!has_phrase("narodzic", "rodzic*"));
        // (scripts without spaces: substrings)
        assert!(has_phrase("年齢確認が必要です", "年齢確認"));
        // (the tables: a page that only talks of transparency is no age gate)
        let desc = n("A transparent theme with a clean design", false);
        let desc2 = n("Apparent beauty, billingual menus", false);
        let r = cl(&[desc, desc2, n("Install", true)], false);
        assert!(matches!(r, Screen::Install(_)), "{r:?}");
        // (but the real phrases still stop)
        let gate = n("Ask a parent to verify your age", false);
        assert!(matches!(
            cl(&[gate, n("Install", true)], false),
            Screen::Stop(Stop::AgeGate)
        ));
        // (a buy word with a digit: whole word only)
        assert!(!looks_like_price("Current 3"));
        assert!(looks_like_price("Rent 3,99"));
    }

    #[test]
    fn a_confirm_sheet_with_price_text_that_is_not_a_button_is_refused() {
        let mut msg = n("US$4.99/month after the free trial", false);
        msg.id = "com.android.vending:id/message".into();
        msg.bounds = (100, 1100, 980, 1240);
        let sheet = [msg, dlg("Continue")];
        assert!(
            matches!(cl(&sheet, true), Screen::Stop(Stop::Paid(_))),
            "{:?}",
            cl(&sheet, true)
        );
        // (a trial or subscription in words, no currency sign)
        for text in [
            "Start your 7-day trial, then billed monthly",
            "Subscription renews every year",
            "Jetzt abonnieren: Testzeitraum",
            "无料トライアル",
            "Try it free, cancel anytime",
        ] {
            let mut msg = n(text, false);
            msg.id = "com.android.vending:id/message".into();
            msg.bounds = (100, 1100, 980, 1240);
            let r = cl(&[msg, dlg("Continue")], true);
            assert!(matches!(r, Screen::Stop(Stop::Paid(_))), "{text}: {r:?}");
        }
        // (the same words in a nested sheet: a descendant of the dialog)
        let mut dialog = n("", false);
        dialog.id = "com.android.vending:id/dialog_container".into();
        dialog.bounds = (0, 900, 1080, 1500);
        let mut text = n("Premium for 3 months free", false);
        text.parent = Some(1);
        text.bounds = (100, 950, 900, 1000);
        let mut button = dlg("Got it");
        button.parent = Some(1);
        let mut v = vec![title(), dialog, text, button];
        v[2].package = VENDING.into();
        let r = classify(&v, &Ctx::new(PKG, true));
        assert!(matches!(r, Screen::Stop(Stop::Paid(_))), "{r:?}");
        // (a plain sheet still confirms)
        let mut msg = n("Your download starts now", false);
        msg.id = "com.android.vending:id/message".into();
        msg.bounds = (100, 1100, 980, 1240);
        assert!(matches!(
            cl(&[msg, dlg("Got it")], true),
            Screen::Confirm(_)
        ));
    }

    #[test]
    fn dumpsys_shapes_of_android_10_to_15() {
        let rec = "com.android.vending/com.google.android.finsky.activities.MainActivity";
        let intent = "intent={act=android.intent.action.VIEW dat=market://details?id=com.example.app flg=0x14000000 pkg=com.android.vending cmp=com.android.vending/.A}";
        // Android 10: mResumedActivity only
        let a10 = format!(
            "ACTIVITY MANAGER ACTIVITIES (dumpsys activity activities)\n  Stack #1: type=standard mode=fullscreen\n    * TaskRecord{{aa #5 A=com.android.vending U=0 StackId=1 sz=1}}\n      * Hist #0: ActivityRecord{{1a2b3c u0 {rec} t5}}\n          packageName=com.android.vending processName=com.android.vending\n          {intent}\n  mResumedActivity: ActivityRecord{{1a2b3c u0 {rec} t5}}\n"
        );
        let r = parse_resumed_full(&a10).unwrap();
        assert_eq!(
            (r.pkg.as_str(), r.user, r.intent_id.as_deref()),
            (VENDING, Some(0), Some(PKG))
        );
        // Android 12-14: topResumedActivity and ResumedActivity per display
        let a13 = format!(
            "ACTIVITY MANAGER ACTIVITIES (dumpsys activity activities)\nDisplay #0 (activities from top to bottom):\n  * Task{{b1 #12 type=standard A=10100:com.android.vending U=0 visible=true}}\n    * Hist  #0: ActivityRecord{{1a2b3c u0 {rec} t12}}\n        packageName=com.android.vending processName=com.android.vending\n        {intent}\n  ResumedActivity: ActivityRecord{{1a2b3c u0 {rec} t12}}\n\n  topResumedActivity=ActivityRecord{{1a2b3c u0 {rec} t12}}\n"
        );
        let r = parse_resumed_full(&a13).unwrap();
        assert_eq!(r.intent_id.as_deref(), Some(PKG));
        // Android 15: the record line carries more tokens
        let a15 = a13.replace(" t12}", " t12 f}");
        assert_eq!(parse_resumed_full(&a15).unwrap().pkg, VENDING);
        // two displays, each with its own resumed activity and no top one:
        // no proof
        let multi =
            format!("{a10}  mResumedActivity: ActivityRecord{{9e9e9e u0 com.other/.Main t7}}\n");
        assert!(parse_resumed_full(&multi).is_err());
        // two top resumed activities: no proof
        let two_top =
            format!("{a13}  topResumedActivity=ActivityRecord{{abc u0 com.other/.Main t7}}\n");
        assert!(parse_resumed_full(&two_top).is_err());
        // a work profile's store: user 10
        let work = a13.replace("1a2b3c u0", "1a2b3c u10");
        let r = parse_resumed_full(&work).unwrap();
        assert_eq!(r.user, Some(10));
        let fg = Foreground {
            resumed: Some(r.pkg),
            resumed_user: r.user,
            intent_id: r.intent_id,
            focus: Some(VENDING.into()),
            focus_user: Some(10),
            unreadable: None,
        };
        assert!(page_proof_for(&fg, PKG, Some(0)).is_err());
        assert!(page_proof_for(&fg, PKG, Some(10)).is_ok());
        // conflicting intents of one record: no proof
        let conflict = format!(
            "{a10}      * Hist #1: ActivityRecord{{1a2b3c u0 {rec} t5}}\n          intent={{act=VIEW dat=market://details?id=com.other.app}}\n"
        );
        assert!(parse_resumed_full(&conflict).is_err());
        // nothing readable
        assert!(parse_resumed_full("Permission Denial: can't dump").is_err());
        assert!(parse_resumed_full("").is_err());
        // focus: Android 10-15
        let w = "  mCurrentFocus=Window{9f u0 com.android.vending/com.google.android.finsky.activities.MainActivity}\n  mFocusedApp=ActivityRecord{1a2b3c u0 com.android.vending/.Main t12}\n";
        assert_eq!(parse_focus_full(w).unwrap(), (Some(0), VENDING.to_owned()));
        let w15 = "Display: mDisplayId=0\n  mCurrentFocus=Window{9f u0 com.android.vending/com.google.android.finsky.activities.MainActivity EXITING}\nDisplay: mDisplayId=1\n  mCurrentFocus=null\n";
        assert_eq!(parse_focus_full(w15).unwrap().1, VENDING);
        // two displays, two focused windows: no proof
        let w2 = "  mCurrentFocus=Window{9f u0 com.android.vending/.Main}\n  mCurrentFocus=Window{a0 u0 com.other/.Main}\n";
        assert!(parse_focus_full(w2).is_err());
        // a window with no component (the notification shade)
        let w3 = "  mCurrentFocus=Window{9f u0 NotificationShade}\n";
        assert_eq!(parse_focus_full(w3).unwrap().1, "NotificationShade");
        assert!(parse_focus_full("mCurrentFocus=null\n").is_err());
        assert!(parse_focus_full("garbage").is_err());
        // an unreadable focus is no proof
        let mut bad = fg.clone();
        bad.unreadable = Some("several windows have the focus".into());
        assert!(page_proof_for(&bad, PKG, Some(10)).is_err());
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
