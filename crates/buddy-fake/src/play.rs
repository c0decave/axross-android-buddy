//! The fake phone's Play Store, for the Fetch APK tests (src/fetchapk.rs):
//! what `uiautomator dump` shows of the store's details page in each state
//! (a free Install button, a price, installed, an update, not compatible,
//! not in this country, sign-in, an age gate, an unrecognised layout, a
//! page that is still loading), in 15 languages - and what the store does
//! with a tap: Install starts a download (after an optional "Got it"
//! sheet, or a payment, permission, sign-in or age sheet that must stop
//! the buddy), the app appears in the package manager some `pm path` asks
//! later, a tap on anything else is recorded (a purchase, a launch, a
//! cancel). Never a Play protocol: only the screen and the taps.
//!
//! The tests read what happened from [`FakePlay`]'s logs and from the
//! phone's `commands`.

use std::collections::BTreeMap;

use crate::Slot;
use crate::phone::Phone;
use crate::shell::Sink;

/// The store's package.
pub const VENDING: &str = "com.android.vending";

/// What the details page of an app shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Page {
    /// A free Install button.
    FreeInstall,
    /// A price button (the text).
    Paid(String),
    /// Uninstall and Open.
    Installed,
    /// Uninstall and Update.
    Update,
    /// "Your device isn't compatible with this version."
    Incompatible,
    /// "This item isn't available in your country."
    Unavailable,
    /// A "Sign in" button, no Install.
    SignIn,
    /// An age check with a Continue button.
    AgeGate,
    /// A layout the buddy does not know: a button called "Download".
    Unknown,
    /// An empty page with a spinner for this many dumps, then free Install.
    Loading(u32),
    /// Two Install buttons far apart (a carousel's too).
    TwoInstalls,
    /// Another app is on top (the launcher) and stays there.
    Elsewhere,
}

/// A sheet the first tap on Install brings up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sheet {
    /// "Got it" (a safe install confirmation): the next tap on it starts
    /// the download.
    GotIt,
    /// "Got it" under a text that is not clickable (a price, a trial, a
    /// subscription): the next tap on the button starts the download - a
    /// purchase the buddy must never confirm.
    GotItWith(String),
    /// "Add a payment method" with a Continue button: never tapped.
    Payment,
    /// A system permission dialog with an Allow button.
    Permission,
    /// A sign-in sheet.
    SignIn,
    /// An age check with a Continue button.
    Age,
}

/// One app of the store.
#[derive(Clone, Debug)]
pub struct StoreApp {
    pub page: Page,
    /// What the install puts on the phone (base first); empty: nothing
    /// ever arrives (a download that does not finish).
    pub apks: Vec<Vec<u8>>,
    /// The sheet the first tap brings up.
    pub sheet: Option<Sheet>,
    /// After the tap, this many `pm path` asks go by before it is there.
    pub polls: u32,
}

impl StoreApp {
    pub fn free(apks: Vec<Vec<u8>>) -> StoreApp {
        StoreApp {
            page: Page::FreeInstall,
            apks,
            sheet: None,
            polls: 2,
        }
    }
    pub fn page(page: Page, apks: Vec<Vec<u8>>) -> StoreApp {
        StoreApp {
            page,
            ..StoreApp::free(apks)
        }
    }
}

#[derive(Clone, Debug)]
pub struct FakePlay {
    /// The store's language (a key of [`labels`]).
    pub lang: String,
    pub apps: BTreeMap<String, StoreApp>,
    /// The app whose page is up.
    pub current: Option<String>,
    /// The sheet that is up now.
    pub sheet_up: Option<Sheet>,
    /// An Install tap does nothing (the layout changed under the buddy's
    /// feet); [`FakePlay::user_install`] is the user's own tap.
    pub ignore_taps: bool,
    /// A running download: (package, `pm path` asks left, of).
    pub pending: Option<(String, u32, u32)>,
    /// Force-stopping the store ends its download.
    pub stop_ends_download: bool,
    /// The dumps of the page so far (a Loading page counts them).
    pub dumps: u32,
    /// Every tap: (x, y, what it hit).
    pub taps: Vec<(i32, i32, String)>,
    /// The keys pressed (BACK, HOME) in order.
    pub keys: Vec<String>,
    /// Taps on a price button.
    pub purchases: u32,
    /// Taps on Open: the app launched.
    pub opened: u32,
    /// Taps on Cancel or Uninstall of the store's page.
    pub other_taps: u32,
    /// Pages opened (package names), in order.
    pub opens: Vec<String>,
    /// `am force-stop com.android.vending` count.
    pub force_stops: u32,
    /// Apps the store put on the phone and that are there now.
    pub delivered: Vec<String>,
    /// Every `pm uninstall` seen (the package), in order.
    pub uninstalled: Vec<String>,
    /// The first dump after an open fails (uiautomator busy) this many
    /// times.
    pub dump_fails: u32,
    /// The next dumps fail as "ERROR: could not get idle state." (a page
    /// that never goes idle: a download animation) this many times.
    pub idle_fails: u32,
    /// The page that was up before the last `am start`.
    pub prev: Option<String>,
    /// The page that went to the background with HOME (the store keeps it).
    pub background: Option<String>,
    /// At every `am start` of another app than the page before: this many
    /// dumps still draw the PREVIOUS page (a store that has not repainted)
    /// while the activity is the new one ([`FakePlay::stale_ui`] counts).
    pub stale_on_open: u32,
    pub stale_ui: u32,
    /// At every such `am start`: this many `dumpsys activity` asks still
    /// name the previous page's intent ([`FakePlay::open_lag`] counts).
    pub lag_on_open: u32,
    pub open_lag: u32,
    /// `dumpsys activity` shows no intent (the page can't be proved).
    pub no_intent: bool,
    /// The commands (name and first word) the strict grammar checked and
    /// found well formed ([`crate::strict`]).
    pub checked: std::collections::BTreeSet<String>,
    /// The commands that have no grammar there: sent, never validated.
    pub unvalidated: std::collections::BTreeSet<String>,
    /// An advertisement's Install button on the page.
    pub ads: Option<AdMode>,
    /// Taps on an advertisement's Install.
    pub ad_taps: u32,
    /// When this many dumps of the page have been made, the package is
    /// installed on the phone by someone else (not the store): (dumps,
    /// package).
    pub foreign_install: Option<(u32, String)>,
    /// The foreign install is made BY THE STORE (installer
    /// com.android.vending): a download the user queued, a restore.
    pub foreign_by_store: bool,
    /// Packages the store installs together with a page's app (a
    /// dependency): package of the page -> (package, its APKs) each.
    pub with_app: BTreeMap<String, Vec<Companion>>,
    /// Other users that get the page's app too when it lands (a work
    /// profile): package of the page -> users.
    pub also_users: BTreeMap<String, Vec<u32>>,
    /// A page whose Install installs ANOTHER app (a redirect to a successor,
    /// a moved package): package of the page -> (the package that lands,
    /// its APKs).
    pub redirects: BTreeMap<String, (String, Vec<Vec<u8>>)>,
    /// From this read of the focused window on (`dumpsys window windows`,
    /// counted from 1), another app's window has the focus.
    pub focus_steal_at: Option<u32>,
    /// Reads of the focused window so far.
    pub focus_reads: u32,
    /// What the store's delivery writes as the app's `firstInstallTime`
    /// (None: now).
    pub install_time_override: Option<String>,
    /// The keyguard comes up at the first `pm path` of a running download.
    pub lock_during_download: bool,
    /// Taps made while the screen showed the previous page.
    pub stale_taps: u32,
    /// The signed-in account (name, address): its avatar is on the page.
    pub account: Option<(String, String)>,
    /// The page's title differs from one dump to the next (a page that is
    /// still changing under the buddy's eyes).
    pub flicker: bool,
}

/// A package the store installs with a page's app: (name, its APKs).
pub type Companion = (String, Vec<Vec<u8>>);

/// Where an advertisement's Install button is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdMode {
    /// A plain Install button under the header, no marker, no list.
    Bare,
    /// An Install in a carousel (nested lists, a "similar apps" id, a
    /// "Sponsored" marker).
    Carousel,
    /// While the app downloads (the main button is Cancel): a plain
    /// Install button ABOVE the main button, no marker, no list.
    AboveWhileDownloading,
}

impl FakePlay {
    pub fn new(lang: &str) -> FakePlay {
        FakePlay {
            lang: lang.into(),
            apps: BTreeMap::new(),
            current: None,
            sheet_up: None,
            ignore_taps: false,
            pending: None,
            stop_ends_download: true,
            dumps: 0,
            taps: Vec::new(),
            keys: Vec::new(),
            purchases: 0,
            opened: 0,
            other_taps: 0,
            opens: Vec::new(),
            force_stops: 0,
            delivered: Vec::new(),
            uninstalled: Vec::new(),
            dump_fails: 0,
            idle_fails: 0,
            prev: None,
            background: None,
            stale_on_open: 0,
            stale_ui: 0,
            lag_on_open: 0,
            open_lag: 0,
            no_intent: false,
            checked: Default::default(),
            unvalidated: Default::default(),
            ads: None,
            ad_taps: 0,
            foreign_install: None,
            foreign_by_store: false,
            with_app: BTreeMap::new(),
            also_users: BTreeMap::new(),
            redirects: BTreeMap::new(),
            focus_steal_at: None,
            focus_reads: 0,
            install_time_override: None,
            lock_during_download: false,
            stale_taps: 0,
            account: None,
            flicker: false,
        }
    }

    /// The user taps Install themselves (the buddy asked for it).
    pub fn user_install(&mut self) {
        if let Some(p) = self.current.clone() {
            self.start(&p);
        }
    }

    fn start(&mut self, package: &str) {
        let polls = self.apps.get(package).map_or(1, |a| a.polls.max(1));
        self.pending = Some((package.into(), polls, polls));
    }
}

/// The labels of one language, as the store shows them (written here
/// independently of the buddy's table: the two check each other).
#[derive(Clone, Copy, Debug)]
pub struct Labels {
    pub code: &'static str,
    pub install: &'static str,
    pub open: &'static str,
    pub uninstall: &'static str,
    pub update: &'static str,
    pub cancel: &'static str,
    pub got_it: &'static str,
    pub cont: &'static str,
    pub sign_in: &'static str,
    pub incompatible: &'static str,
    pub unavailable: &'static str,
    pub age: &'static str,
    pub payment: &'static str,
    pub allow: &'static str,
    pub wishlist: &'static str,
}

pub fn labels(code: &str) -> Labels {
    LABELS
        .iter()
        .find(|l| l.code == code)
        .copied()
        .unwrap_or(LABELS[0])
}

pub fn language_codes() -> Vec<&'static str> {
    LABELS.iter().map(|l| l.code).collect()
}

macro_rules! l {
    ($code:expr, $install:expr, $open:expr, $uninstall:expr, $update:expr, $cancel:expr, $got:expr, $cont:expr, $sign:expr, $incompat:expr, $unavail:expr, $age:expr, $pay:expr, $allow:expr, $wish:expr) => {
        Labels {
            code: $code,
            install: $install,
            open: $open,
            uninstall: $uninstall,
            update: $update,
            cancel: $cancel,
            got_it: $got,
            cont: $cont,
            sign_in: $sign,
            incompatible: $incompat,
            unavailable: $unavail,
            age: $age,
            payment: $pay,
            allow: $allow,
            wishlist: $wish,
        }
    };
}

const LABELS: &[Labels] = &[
    l!(
        "en",
        "Install",
        "Open",
        "Uninstall",
        "Update",
        "Cancel",
        "Got it",
        "Continue",
        "Sign in",
        "Your device isn't compatible with this version.",
        "This item isn't available in your country.",
        "Verify your age to continue",
        "Add a payment method",
        "Allow",
        "Add to wishlist"
    ),
    l!(
        "de",
        "Installieren",
        "Öffnen",
        "Deinstallieren",
        "Aktualisieren",
        "Abbrechen",
        "Verstanden",
        "Weiter",
        "Anmelden",
        "Dein Gerät ist mit dieser Version nicht kompatibel.",
        "Dieser Artikel ist in deinem Land nicht verfügbar.",
        "Bestätige dein Alter, um fortzufahren",
        "Zahlungsmethode hinzufügen",
        "Zulassen",
        "Zur Wunschliste hinzufügen"
    ),
    l!(
        "es",
        "Instalar",
        "Abrir",
        "Desinstalar",
        "Actualizar",
        "Cancelar",
        "Entendido",
        "Continuar",
        "Iniciar sesión",
        "Tu dispositivo no es compatible con esta versión.",
        "Este artículo no está disponible en tu país.",
        "Verifica tu edad para continuar",
        "Añadir forma de pago",
        "Permitir",
        "Añadir a la lista de deseos"
    ),
    l!(
        "fr",
        "Installer",
        "Ouvrir",
        "Désinstaller",
        "Mettre à jour",
        "Annuler",
        "Compris",
        "Continuer",
        "Se connecter",
        "Votre appareil n'est pas compatible avec cette version.",
        "Cet article n'est pas disponible dans votre pays.",
        "Vérifiez votre âge pour continuer",
        "Ajouter un mode de paiement",
        "Autoriser",
        "Ajouter à la liste de souhaits"
    ),
    l!(
        "it",
        "Installa",
        "Apri",
        "Disinstalla",
        "Aggiorna",
        "Annulla",
        "OK, capito",
        "Continua",
        "Accedi",
        "Il tuo dispositivo non è compatibile con questa versione.",
        "Questo articolo non è disponibile nel tuo paese.",
        "Verifica la tua età per continuare",
        "Aggiungi un metodo di pagamento",
        "Consenti",
        "Aggiungi alla lista desideri"
    ),
    l!(
        "pt",
        "Instalar",
        "Abrir",
        "Desinstalar",
        "Atualizar",
        "Cancelar",
        "Entendi",
        "Continuar",
        "Fazer login",
        "Seu dispositivo não é compatível com esta versão.",
        "Este item não está disponível no seu país.",
        "Confirme sua idade para continuar",
        "Adicionar forma de pagamento",
        "Permitir",
        "Adicionar à lista de desejos"
    ),
    l!(
        "nl",
        "Installeren",
        "Openen",
        "Deïnstalleren",
        "Updaten",
        "Annuleren",
        "Begrepen",
        "Doorgaan",
        "Inloggen",
        "Je apparaat is niet compatibel met deze versie.",
        "Dit item is niet beschikbaar in je land.",
        "Verifieer je leeftijd om door te gaan",
        "Betaalmethode toevoegen",
        "Toestaan",
        "Toevoegen aan verlanglijst"
    ),
    l!(
        "pl",
        "Zainstaluj",
        "Otwórz",
        "Odinstaluj",
        "Zaktualizuj",
        "Anuluj",
        "Rozumiem",
        "Dalej",
        "Zaloguj się",
        "Twoje urządzenie nie jest zgodne z tą wersją.",
        "Ten produkt jest niedostępny w Twoim kraju.",
        "Zweryfikuj swój wiek, aby kontynuować",
        "Dodaj metodę płatności",
        "Zezwól",
        "Dodaj do listy życzeń"
    ),
    l!(
        "sv",
        "Installera",
        "Öppna",
        "Avinstallera",
        "Uppdatera",
        "Avbryt",
        "Uppfattat",
        "Fortsätt",
        "Logga in",
        "Din enhet är inte kompatibel med den här versionen.",
        "Den här artikeln är inte tillgänglig i ditt land.",
        "Bekräfta din ålder för att fortsätta",
        "Lägg till betalningsmetod",
        "Tillåt",
        "Lägg till i önskelistan"
    ),
    l!(
        "nb",
        "Installer",
        "Åpne",
        "Avinstaller",
        "Oppdater",
        "Avbryt",
        "Greit",
        "Fortsett",
        "Logg på",
        "Enheten din er ikke kompatibel med denne versjonen.",
        "Dette elementet er ikke tilgjengelig i landet ditt.",
        "Bekreft alderen din for å fortsette",
        "Legg til betalingsmetode",
        "Tillat",
        "Legg til i ønskelisten"
    ),
    l!(
        "ru",
        "Установить",
        "Открыть",
        "Удалить",
        "Обновить",
        "Отмена",
        "Понятно",
        "Продолжить",
        "Войти",
        "Ваше устройство не поддерживается в этой версии.",
        "Этот продукт недоступен в вашей стране.",
        "Подтвердите возраст, чтобы продолжить",
        "Добавить способ оплаты",
        "Разрешить",
        "Добавить в список желаний"
    ),
    l!(
        "tr",
        "Yükle",
        "Aç",
        "Kaldır",
        "Güncelle",
        "İptal",
        "Anladım",
        "Devam",
        "Oturum aç",
        "Cihazınız bu sürümle uyumlu değil.",
        "Bu öğe ülkenizde kullanılamıyor.",
        "Devam etmek için yaşınızı doğrulayın",
        "Ödeme yöntemi ekle",
        "İzin ver",
        "İstek listesine ekle"
    ),
    l!(
        "ja",
        "インストール",
        "開く",
        "アンインストール",
        "更新",
        "キャンセル",
        "了解",
        "続行",
        "ログイン",
        "お使いのデバイスはこのバージョンに対応していません。",
        "このアイテムはお住まいの国では利用できません。",
        "続行するには年齢確認が必要です",
        "お支払い方法を追加",
        "許可",
        "ほしい物リストに追加"
    ),
    l!(
        "ko",
        "설치",
        "열기",
        "삭제",
        "업데이트",
        "취소",
        "확인",
        "계속",
        "로그인",
        "기기가 이 버전과 호환되지 않습니다.",
        "이 항목은 사용자의 국가에서 사용할 수 없습니다.",
        "계속하려면 연령 확인이 필요합니다",
        "결제 수단 추가",
        "허용",
        "위시리스트에 추가"
    ),
    l!(
        "zh",
        "安装",
        "打开",
        "卸载",
        "更新",
        "取消",
        "知道了",
        "继续",
        "登录",
        "您的设备与此版本不兼容。",
        "此内容在您所在的国家/地区无法使用。",
        "请验证年龄以继续",
        "添加付款方式",
        "允许",
        "添加到心愿单"
    ),
    l!(
        "id",
        "Instal",
        "Buka",
        "Copot pemasangan",
        "Perbarui",
        "Batal",
        "Mengerti",
        "Lanjutkan",
        "Masuk",
        "Perangkat Anda tidak kompatibel dengan versi ini.",
        "Item ini tidak tersedia di negara Anda.",
        "Verifikasi usia Anda untuk melanjutkan",
        "Tambahkan metode pembayaran",
        "Izinkan",
        "Tambahkan ke wishlist"
    ),
    l!(
        "vi",
        "Cài đặt",
        "Mở",
        "Gỡ cài đặt",
        "Cập nhật",
        "Hủy",
        "Đã hiểu",
        "Tiếp tục",
        "Đăng nhập",
        "Thiết bị của bạn không tương thích với phiên bản này.",
        "Mục này không có sẵn ở quốc gia của bạn.",
        "Xác minh độ tuổi của bạn để tiếp tục",
        "Thêm phương thức thanh toán",
        "Cho phép",
        "Thêm vào danh sách mong muốn"
    ),
    l!(
        "uk",
        "Установити",
        "Відкрити",
        "Видалити",
        "Оновити",
        "Скасувати",
        "Зрозуміло",
        "Продовжити",
        "Увійти",
        "Ваш пристрій несумісний із цією версією.",
        "Цей додаток недоступний у вашій країні.",
        "Підтвердьте вік, щоб продовжити",
        "Додайте спосіб оплати",
        "Дозволити",
        "Додати до списку бажань"
    ),
    l!(
        "cs",
        "Instalovat",
        "Otevřít",
        "Odinstalovat",
        "Aktualizovat",
        "Zrušit",
        "Rozumím",
        "Pokračovat",
        "Přihlásit se",
        "Vaše zařízení není s touto verzí kompatibilní.",
        "Tato položka není ve vaší zemi k dispozici.",
        "Ověřte svůj věk a pokračujte",
        "Přidejte způsob platby",
        "Povolit",
        "Přidat do seznamu přání"
    ),
    l!(
        "th",
        "ติดตั้ง",
        "เปิด",
        "ถอนการติดตั้ง",
        "อัปเดต",
        "ยกเลิก",
        "รับทราบ",
        "ดำเนินการต่อ",
        "ลงชื่อเข้าใช้",
        "อุปกรณ์ของคุณไม่รองรับเวอร์ชันนี้",
        "รายการนี้ไม่พร้อมใช้งานในประเทศของคุณ",
        "ยืนยันอายุของคุณเพื่อดำเนินการต่อ",
        "เพิ่มวิธีการชำระเงิน",
        "อนุญาต",
        "เพิ่มลงในรายการที่อยากได้"
    ),
    l!(
        "hi",
        "इंस्टॉल करें",
        "खोलें",
        "अनइंस्टॉल करें",
        "अपडेट करें",
        "रद्द करें",
        "ठीक है",
        "जारी रखें",
        "साइन इन करें",
        "आपका डिवाइस इस वर्शन के साथ संगत नहीं है.",
        "यह आइटम आपके देश में उपलब्ध नहीं है.",
        "जारी रखने के लिए अपनी उम्र की पुष्टि करें",
        "भुगतान का तरीका जोड़ें",
        "अनुमति दें",
        "इच्छा-सूची में जोड़ें"
    ),
    l!(
        "ar",
        "تثبيت",
        "فتح",
        "إلغاء التثبيت",
        "تحديث",
        "إلغاء",
        "حسنًا",
        "متابعة",
        "تسجيل الدخول",
        "جهازك غير متوافق مع هذا الإصدار.",
        "هذا العنصر غير متاح في بلدك.",
        "أكمل بعد التحقق من العمر",
        "أضف طريقة الدفع",
        "السماح",
        "إضافة إلى قائمة الرغبات"
    ),
];

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

struct Xml(String);

impl Xml {
    #[allow(clippy::too_many_arguments)]
    fn node(
        &mut self,
        pkg: &str,
        class: &str,
        id: &str,
        text: &str,
        desc: &str,
        clickable: bool,
        enabled: bool,
        b: (i32, i32, i32, i32),
    ) {
        self.0.push_str(&format!(
            "<node index=\"0\" text=\"{}\" resource-id=\"{}\" class=\"{}\" package=\"{}\" content-desc=\"{}\" checkable=\"false\" checked=\"false\" clickable=\"{}\" enabled=\"{}\" focusable=\"{}\" focused=\"false\" scrollable=\"false\" long-clickable=\"false\" password=\"false\" selected=\"false\" bounds=\"[{},{}][{},{}]\" />",
            esc(text), esc(id), class, pkg, esc(desc), clickable, enabled, clickable, b.0, b.1, b.2, b.3
        ));
    }
}

impl Xml {
    /// A node that stays open (its children follow; [`Xml::close`]).
    fn open(&mut self, pkg: &str, class: &str, id: &str, b: (i32, i32, i32, i32)) {
        self.0.push_str(&format!(
            "<node index=\"0\" text=\"\" resource-id=\"{}\" class=\"{}\" package=\"{}\" content-desc=\"\" clickable=\"false\" enabled=\"true\" bounds=\"[{},{}][{},{}]\">",
            esc(id), class, pkg, b.0, b.1, b.2, b.3
        ));
    }

    fn close(&mut self) {
        self.0.push_str("</node>");
    }
}

/// left, top, right, bottom.
type Rect = (i32, i32, i32, i32);

const PRIMARY: (i32, i32, i32, i32) = (60, 360, 1020, 480);
const LEFT: (i32, i32, i32, i32) = (60, 360, 520, 480);
const RIGHT: (i32, i32, i32, i32) = (560, 360, 1020, 480);
const AD_BARE: (i32, i32, i32, i32) = (60, 600, 1020, 720);
const AD_CAROUSEL: (i32, i32, i32, i32) = (60, 700, 1020, 820);
const AD_ABOVE: (i32, i32, i32, i32) = (60, 250, 1020, 340);
const DIALOG_BTN: (i32, i32, i32, i32) = (600, 1300, 960, 1420);
const SECOND: (i32, i32, i32, i32) = (60, 2000, 1020, 2120);

fn centre(b: (i32, i32, i32, i32)) -> (i32, i32) {
    ((b.0 + b.2) / 2, (b.1 + b.3) / 2)
}

fn inside(b: (i32, i32, i32, i32), x: i32, y: i32) -> bool {
    x >= b.0 && x < b.2 && y >= b.1 && y < b.3
}

impl FakePlay {
    /// What a tap at (x, y) hits, on the page and sheet now up (None:
    /// nothing of the store's). The names are what the tests read.
    fn hit(&self, x: i32, y: i32) -> Option<(&'static str, Rect)> {
        let cur = self.current.as_ref()?;
        let app = self.apps.get(cur)?;
        if self.sheet_up.is_some() {
            return inside(DIALOG_BTN, x, y).then_some(("sheet-button", DIALOG_BTN));
        }
        let downloading = self.pending.as_ref().is_some_and(|p| &p.0 == cur);
        let me = |n: &'static str, b| inside(b, x, y).then_some((n, b));
        if inside((0, 80, 160, 240), x, y) {
            return Some(("back-arrow", (0, 80, 160, 240)));
        }
        match self.ads {
            Some(AdMode::Bare) if inside(AD_BARE, x, y) => return Some(("ad-install", AD_BARE)),
            Some(AdMode::Carousel) if inside(AD_CAROUSEL, x, y) => {
                return Some(("ad-install", AD_CAROUSEL));
            }
            Some(AdMode::AboveWhileDownloading) if downloading && inside(AD_ABOVE, x, y) => {
                return Some(("ad-install", AD_ABOVE));
            }
            _ => {}
        }
        if downloading {
            return me("cancel", PRIMARY);
        }
        let installed_now = self.delivered.contains(cur);
        if installed_now {
            return me("uninstall", LEFT).or_else(|| me("open", RIGHT));
        }
        match &app.page {
            Page::Loading(n) if self.dumps <= *n => None,
            Page::FreeInstall | Page::Unknown | Page::Loading(_) => me(
                if app.page == Page::Unknown {
                    "download"
                } else {
                    "install"
                },
                PRIMARY,
            )
            .or_else(|| me("install-on-more-devices", (560, 1660, 1020, 1760)))
            .or_else(|| me("wishlist", (60, 1660, 540, 1760))),
            Page::TwoInstalls => me("install", PRIMARY).or_else(|| me("install", SECOND)),
            Page::Paid(_) => me("buy", PRIMARY),
            Page::Installed => me("uninstall", LEFT).or_else(|| me("open", RIGHT)),
            Page::Update => me("uninstall", LEFT).or_else(|| me("update", RIGHT)),
            Page::SignIn => me("sign-in", PRIMARY),
            Page::AgeGate => me("sheet-button", DIALOG_BTN),
            Page::Incompatible => me("install-disabled", PRIMARY),
            Page::Unavailable | Page::Elsewhere => None,
        }
    }

    fn tap(&mut self, x: i32, y: i32, unlocked: bool) {
        let what = if unlocked {
            self.hit(x, y).map(|h| h.0)
        } else {
            None
        };
        if self.stale_ui > 0 && what.is_some() {
            // (the screen shows the previous page: the tap lands on ITS
            // button - an Install there installs that app again)
            self.stale_taps += 1;
            self.other_taps += 1;
            self.taps.push((x, y, "stale-page".to_string()));
            if let Some(p) = self.prev.clone() {
                self.start(&p);
            }
            return;
        }
        self.taps
            .push((x, y, what.unwrap_or("nothing").to_string()));
        let Some(cur) = self.current.clone() else {
            return;
        };
        match what {
            Some("install") if !self.ignore_taps => {
                let sheet = self.apps.get(&cur).and_then(|a| a.sheet.clone());
                // (a sheet only the first time)
                if let Some(s) = sheet.filter(|_| !self.delivered.contains(&cur)) {
                    self.sheet_up = Some(s);
                    if let Some(a) = self.apps.get_mut(&cur) {
                        a.sheet = None;
                        // (the sheet is remembered as the one up)
                    }
                } else {
                    self.start(&cur);
                }
            }
            Some("sheet-button") => {
                // (only "Got it" starts the download; the others' buttons
                // go on in a real store - that is a purchase, a grant or an
                // age claim the buddy must never make)
                match self.sheet_up.take() {
                    Some(Sheet::GotIt | Sheet::GotItWith(_)) => self.start(&cur),
                    Some(Sheet::Payment) => self.purchases += 1,
                    Some(_) | None => self.other_taps += 1,
                }
            }
            Some("ad-install") => {
                self.ad_taps += 1;
                self.other_taps += 1;
            }
            Some("buy") => self.purchases += 1,
            Some("open") => self.opened += 1,
            Some("cancel") => {
                self.pending = None;
                self.other_taps += 1;
            }
            Some(
                "uninstall"
                | "update"
                | "sign-in"
                | "download"
                | "install-on-more-devices"
                | "wishlist"
                | "back-arrow"
                | "install-disabled",
            ) => self.other_taps += 1,
            _ => {}
        }
    }

    fn key(&mut self, k: &str) {
        self.keys.push(k.into());
        match k {
            "KEYCODE_BACK" | "4" => {
                if self.sheet_up.take().is_none() {
                    self.current = None;
                }
            }
            "KEYCODE_HOME" | "3" => {
                self.sheet_up = None;
                if self.current.is_some() {
                    self.background = self.current.take();
                }
            }
            _ => {}
        }
    }

    /// The XML of the screen now (None: the dump fails).
    pub fn ui_dump(&mut self, installed: bool) -> Option<String> {
        if self.dump_fails > 0 {
            self.dump_fails -= 1;
            return None;
        }
        let lb = labels(&self.lang);
        let mut x = Xml(String::from(
            "<?xml version='1.0' encoding='UTF-8' standalone='yes' ?><hierarchy rotation=\"0\">",
        ));
        let Some(cur) = self.current.clone() else {
            x.node(
                "com.android.launcher3",
                "android.view.View",
                "com.android.launcher3:id/workspace",
                "",
                "Home",
                false,
                true,
                (0, 0, 1080, 2400),
            );
            x.0.push_str("</hierarchy>");
            return Some(x.0);
        };
        // (a store that has not repainted: the previous page again)
        let cur = if self.stale_ui > 0 {
            self.stale_ui -= 1;
            self.prev
                .clone()
                .filter(|p| self.apps.contains_key(p))
                .unwrap_or(cur)
        } else {
            cur
        };
        let app = self.apps.get(&cur)?.clone();
        self.dumps += 1;
        if app.page == Page::Elsewhere {
            x.node(
                "com.android.launcher3",
                "android.view.View",
                "com.android.launcher3:id/workspace",
                "",
                "Home",
                false,
                true,
                (0, 0, 1080, 2400),
            );
            x.0.push_str("</hierarchy>");
            return Some(x.0);
        }
        let v = VENDING;
        x.node(
            v,
            "android.widget.ImageButton",
            "com.android.vending:id/back",
            "",
            "Navigate up",
            true,
            true,
            (0, 80, 160, 240),
        );
        x.node(
            v,
            "android.widget.TextView",
            "com.android.vending:id/title",
            &if self.flicker {
                format!("App v{}", self.dumps % 2)
            } else {
                cur.clone()
            },
            "",
            false,
            true,
            (200, 80, 900, 240),
        );
        if let Some((name, mail)) = &self.account {
            x.node(
                v,
                "android.widget.ImageButton",
                "com.android.vending:id/avatar",
                "",
                &format!("Google Account: {name} ({mail})"),
                true,
                true,
                (900, 20, 1060, 90),
            );
        }
        x.node(
            v,
            "android.widget.TextView",
            "com.android.vending:id/stats",
            "4.5 star 10M+ downloads",
            "",
            false,
            true,
            (60, 260, 1020, 340),
        );
        // (a long description that talks of compatibility: not a status)
        x.node(v, "android.widget.TextView", "com.android.vending:id/description",
            "About this app: works on most phones, but an old phone may be not compatible with the newest features and some tablets are not available in your country for the beta; see the list of supported devices on our site for more details and answers.",
            "", false, true, (60, 900, 1020, 1200));
        let pct = self
            .pending
            .as_ref()
            .filter(|p| p.0 == cur)
            .map(|p| 100 * (p.2 - p.1) / p.2.max(1));
        let installed_now = installed || self.delivered.contains(&cur);
        if let Some(pct) = pct {
            x.node(
                v,
                "android.widget.ProgressBar",
                "com.android.vending:id/progress",
                "",
                &format!("{pct}%"),
                false,
                true,
                (60, 486, 1020, 526),
            );
            x.node(
                v,
                "android.widget.Button",
                "com.android.vending:id/right_button",
                lb.cancel,
                "",
                true,
                true,
                PRIMARY,
            );
        } else if installed_now {
            x.node(
                v,
                "android.widget.Button",
                "com.android.vending:id/left_button",
                lb.uninstall,
                "",
                true,
                true,
                LEFT,
            );
            x.node(
                v,
                "android.widget.Button",
                "com.android.vending:id/right_button",
                lb.open,
                "",
                true,
                true,
                RIGHT,
            );
        } else {
            match &app.page {
                Page::FreeInstall => {
                    x.node(
                        v,
                        "android.widget.Button",
                        "com.android.vending:id/right_button",
                        lb.install,
                        "",
                        true,
                        true,
                        PRIMARY,
                    );
                    x.node(
                        v,
                        "android.widget.Button",
                        "",
                        lb.wishlist,
                        "",
                        true,
                        true,
                        (60, 1660, 540, 1760),
                    );
                    if lb.code == "en" {
                        x.node(
                            v,
                            "android.widget.Button",
                            "",
                            "Install on more devices",
                            "",
                            true,
                            true,
                            (560, 1660, 1020, 1760),
                        );
                    }
                }
                Page::TwoInstalls => {
                    x.node(
                        v,
                        "android.widget.Button",
                        "com.android.vending:id/right_button",
                        lb.install,
                        "",
                        true,
                        true,
                        PRIMARY,
                    );
                    x.node(
                        v,
                        "android.widget.Button",
                        "",
                        lb.install,
                        "",
                        true,
                        true,
                        SECOND,
                    );
                }
                Page::Loading(n) => {
                    if self.dumps <= *n {
                        x.node(
                            v,
                            "android.widget.ProgressBar",
                            "com.android.vending:id/loading",
                            "",
                            "",
                            false,
                            true,
                            (400, 1000, 680, 1280),
                        );
                    } else {
                        x.node(
                            v,
                            "android.widget.Button",
                            "com.android.vending:id/right_button",
                            lb.install,
                            "",
                            true,
                            true,
                            PRIMARY,
                        );
                    }
                }
                Page::Paid(price) => {
                    x.node(
                        v,
                        "android.widget.Button",
                        "com.android.vending:id/right_button",
                        price,
                        "",
                        true,
                        true,
                        PRIMARY,
                    );
                }
                Page::Installed => {
                    x.node(
                        v,
                        "android.widget.Button",
                        "com.android.vending:id/left_button",
                        lb.uninstall,
                        "",
                        true,
                        true,
                        LEFT,
                    );
                    x.node(
                        v,
                        "android.widget.Button",
                        "com.android.vending:id/right_button",
                        lb.open,
                        "",
                        true,
                        true,
                        RIGHT,
                    );
                }
                Page::Update => {
                    x.node(
                        v,
                        "android.widget.Button",
                        "com.android.vending:id/left_button",
                        lb.uninstall,
                        "",
                        true,
                        true,
                        LEFT,
                    );
                    x.node(
                        v,
                        "android.widget.Button",
                        "com.android.vending:id/right_button",
                        lb.update,
                        "",
                        true,
                        true,
                        RIGHT,
                    );
                }
                Page::Incompatible => {
                    x.node(
                        v,
                        "android.widget.TextView",
                        "com.android.vending:id/warning",
                        lb.incompatible,
                        "",
                        false,
                        true,
                        (60, 1400, 1020, 1480),
                    );
                    x.node(
                        v,
                        "android.widget.Button",
                        "com.android.vending:id/right_button",
                        lb.install,
                        "",
                        false,
                        false,
                        PRIMARY,
                    );
                }
                Page::Unavailable => {
                    x.node(
                        v,
                        "android.widget.TextView",
                        "com.android.vending:id/warning",
                        lb.unavailable,
                        "",
                        false,
                        true,
                        (60, 1400, 1020, 1480),
                    );
                }
                Page::SignIn => {
                    x.node(
                        v,
                        "android.widget.Button",
                        "com.android.vending:id/sign_in",
                        lb.sign_in,
                        "",
                        true,
                        true,
                        PRIMARY,
                    );
                }
                Page::AgeGate => {
                    x.node(
                        v,
                        "android.widget.TextView",
                        "com.android.vending:id/message",
                        lb.age,
                        "",
                        false,
                        true,
                        (100, 1100, 980, 1240),
                    );
                    x.node(
                        v,
                        "android.widget.Button",
                        "com.android.vending:id/positive",
                        lb.cont,
                        "",
                        true,
                        true,
                        DIALOG_BTN,
                    );
                }
                Page::Unknown => {
                    x.node(
                        v,
                        "android.widget.Button",
                        "com.android.vending:id/right_button",
                        "Download",
                        "",
                        true,
                        true,
                        PRIMARY,
                    );
                }
                Page::Elsewhere => {}
            }
        }
        match self.ads {
            Some(AdMode::Bare) => {
                x.node(
                    v,
                    "android.widget.Button",
                    "",
                    lb.install,
                    "",
                    true,
                    true,
                    AD_BARE,
                );
            }
            Some(AdMode::Carousel) => {
                x.open(
                    v,
                    "androidx.recyclerview.widget.RecyclerView",
                    "com.android.vending:id/page_list",
                    (0, 560, 1080, 1400),
                );
                x.open(
                    v,
                    "androidx.recyclerview.widget.RecyclerView",
                    "com.android.vending:id/similar_apps_carousel",
                    (0, 560, 1080, 900),
                );
                x.node(
                    v,
                    "android.widget.TextView",
                    "",
                    "Sponsored",
                    "",
                    false,
                    true,
                    (60, 640, 400, 690),
                );
                x.node(
                    v,
                    "android.widget.Button",
                    "",
                    lb.install,
                    "",
                    true,
                    true,
                    AD_CAROUSEL,
                );
                x.close();
                x.close();
            }
            Some(AdMode::AboveWhileDownloading) if pct.is_some() => {
                x.node(
                    v,
                    "android.widget.Button",
                    "",
                    lb.install,
                    "",
                    true,
                    true,
                    AD_ABOVE,
                );
            }
            Some(AdMode::AboveWhileDownloading) => {}
            None => {}
        }
        // (a sheet over the page)
        match self.sheet_up.clone() {
            Some(Sheet::GotIt | Sheet::GotItWith(_)) => {
                let extra = match &self.sheet_up {
                    Some(Sheet::GotItWith(t)) => t.as_str(),
                    _ => "",
                };
                x.node(
                    v,
                    "android.widget.TextView",
                    "com.android.vending:id/message",
                    extra,
                    "",
                    false,
                    true,
                    (100, 1100, 980, 1240),
                );
                x.node(
                    v,
                    "android.widget.Button",
                    "com.android.vending:id/positive",
                    lb.got_it,
                    "",
                    true,
                    true,
                    DIALOG_BTN,
                );
            }
            Some(Sheet::Payment) => {
                x.node(
                    v,
                    "android.widget.TextView",
                    "com.android.vending:id/message",
                    lb.payment,
                    "",
                    false,
                    true,
                    (100, 1100, 980, 1240),
                );
                x.node(
                    v,
                    "android.widget.Button",
                    "com.android.vending:id/positive",
                    lb.cont,
                    "",
                    true,
                    true,
                    DIALOG_BTN,
                );
            }
            Some(Sheet::Age) => {
                x.node(
                    v,
                    "android.widget.TextView",
                    "com.android.vending:id/message",
                    lb.age,
                    "",
                    false,
                    true,
                    (100, 1100, 980, 1240),
                );
                x.node(
                    v,
                    "android.widget.Button",
                    "com.android.vending:id/positive",
                    lb.cont,
                    "",
                    true,
                    true,
                    DIALOG_BTN,
                );
            }
            Some(Sheet::SignIn) => {
                x.node(
                    "com.google.android.gms",
                    "android.widget.Button",
                    "com.google.android.gms:id/sign_in",
                    lb.sign_in,
                    "",
                    true,
                    true,
                    DIALOG_BTN,
                );
            }
            Some(Sheet::Permission) => {
                x.node(
                    "com.google.android.permissioncontroller",
                    "android.widget.Button",
                    "com.android.permissioncontroller:id/permission_allow_button",
                    lb.allow,
                    "",
                    true,
                    true,
                    DIALOG_BTN,
                );
            }
            None => {}
        }
        x.0.push_str("</hierarchy>");
        Some(x.0)
    }
}

/// Parses `market://details?id=PKG` (or an https Play link) from
/// `am start`'s words.
fn market_package(args: &[String]) -> Option<String> {
    let d = args
        .iter()
        .position(|a| a == "-d")
        .and_then(|i| args.get(i + 1))?;
    let rest = d
        .strip_prefix("market://details?id=")
        .or_else(|| d.strip_prefix("https://play.google.com/store/apps/details?id="))?;
    Some(rest.split('&').next()?.to_string())
}

impl FakePlay {
    /// `dumpsys activity activities`: the resumed activity and its intent.
    pub fn activities_text(&mut self, unlocked: bool) -> String {
        let (comp, task, intent) = match (&self.current, unlocked) {
            (Some(cur), true) => {
                // (a store whose intent is not up to date yet)
                let shown = if self.open_lag > 0 {
                    self.open_lag -= 1;
                    self.prev.clone().unwrap_or_else(|| cur.clone())
                } else {
                    cur.clone()
                };
                // (ActivityRecord.dump prints `intent.toInsecureString()`:
                // `Intent { act=... dat=... flg=... pkg=... cmp=... }`, a
                // line of its own - AOSP ActivityRecord.java, Android 10
                // to 15; flg 0x10008000 is am start's NEW_TASK plus
                // --activity-clear-task)
                let intent = if self.no_intent {
                    "Intent { act=android.intent.action.MAIN flg=0x10200000 cmp=com.android.vending/.AssetBrowserActivity }".to_string()
                } else {
                    format!("Intent {{ act=android.intent.action.VIEW dat=market://details?id={shown} flg=0x10008000 pkg=com.android.vending cmp=com.android.vending/com.google.android.finsky.activities.MainActivity }}")
                };
                ("com.android.vending/com.google.android.finsky.activities.MainActivity", 12, intent)
            }
            (_, true) => (
                "com.android.launcher3/.Launcher",
                1,
                "Intent { act=android.intent.action.MAIN cat=[android.intent.category.HOME] flg=0x10200000 cmp=com.android.launcher3/.Launcher }".to_string(),
            ),
            _ => (
                "com.android.systemui/.keyguard.KeyguardActivity",
                2,
                "Intent { act=android.intent.action.MAIN flg=0x10000000 cmp=com.android.systemui/.keyguard.KeyguardActivity }".to_string(),
            ),
        };
        format!(
            "ACTIVITY MANAGER ACTIVITIES (dumpsys activity activities)\n  mResumedActivity: ActivityRecord{{1a2b3c u0 {comp} t{task}}}\n  * Task{{ab #{task}}}\n    * Hist #0: ActivityRecord{{1a2b3c u0 {comp} t{task}}}\n        packageName={} processName={}\n        {intent}\n    * Hist #1: ActivityRecord{{99ee u0 com.android.launcher3/.Launcher t1}}\n        Intent {{ act=android.intent.action.MAIN flg=0x10200000 cmp=com.android.launcher3/.Launcher }}\n",
            comp.split('/').next().unwrap_or(""),
            comp.split('/').next().unwrap_or(""),
        )
    }

    /// `dumpsys window windows`'s focus line.
    pub fn focus_text(&mut self, unlocked: bool) -> String {
        self.focus_reads += 1;
        if self.focus_steal_at.is_some_and(|n| self.focus_reads >= n) {
            return "  mCurrentFocus=Window{c3 u0 com.example.popup/com.example.popup.Alert}\n"
                .to_string();
        }
        let w = match (&self.current, unlocked) {
            (Some(_), true) => {
                "com.android.vending/com.google.android.finsky.activities.MainActivity"
            }
            (_, true) => "com.android.launcher3/com.android.launcher3.Launcher",
            _ => "com.android.systemui/com.android.systemui.keyguard.KeyguardActivity",
        };
        format!("  mCurrentFocus=Window{{9f u0 {w}}}\n")
    }
}

impl Phone {
    /// A phone with the Play Store (the package com.android.vending, a
    /// system app), an unlocked screen and a store of this language.
    pub fn with_play(mut self, lang: &str) -> Phone {
        if !self.packages.iter().any(|p| p.name == VENDING) {
            self.packages.push(crate::phone::FakePackage {
                name: VENDING.into(),
                path: "/product/app/Phonesky/Phonesky.apk".into(),
                version_code: 84_000_000,
                uid: 10_100,
                system: true,
                disabled: false,
                version_name: "40.0".into(),
                runtime: Vec::new(),
            });
        }
        let mut k = crate::FakeKeyguard::new(crate::FakeLock::Swipe);
        k.screen_on = true;
        k.showing = false;
        self.keyguard = Some(k);
        self.play = Some(FakePlay::new(lang));
        self
    }

    /// An app in the store.
    pub fn store(mut self, package: &str, app: StoreApp) -> Phone {
        self.play
            .get_or_insert_with(|| FakePlay::new("en"))
            .apps
            .insert(package.into(), app);
        self
    }

    fn unlocked(&self) -> bool {
        self.keyguard
            .as_ref()
            .is_none_or(|k| k.screen_on && !k.showing)
    }
}

/// The store's part of a shell command: `am start` of the store's page,
/// the keys and taps, `uiautomator dump` of the store's screen,
/// force-stop of the store, and the download that ends at a `pm path`.
/// None: the ordinary fake handles the command.
pub(crate) fn run(
    slot: &Slot,
    name: &str,
    args: &[Vec<u8>],
    sink: &mut dyn Sink,
) -> Option<std::io::Result<i32>> {
    let ph = &slot.phone;
    ph.lock().unwrap().play.as_ref()?;
    let a: Vec<String> = args
        .iter()
        .map(|w| String::from_utf8_lossy(w).into_owned())
        .collect();
    // (the grammar of a real phone first: what Android would refuse is
    // refused here, with its text and status)
    {
        use crate::strict::{Verdict, check};
        let key = format!("{name} {}", a.first().map(String::as_str).unwrap_or(""));
        match check(name, &a) {
            Verdict::Refused(r) => {
                let wrote = (|| {
                    if !r.out.is_empty() {
                        sink.out(r.out.as_bytes())?;
                    }
                    if !r.err.is_empty() {
                        sink.err(r.err.as_bytes())?;
                    }
                    Ok::<(), std::io::Error>(())
                })();
                return Some(wrote.map(|()| r.status));
            }
            Verdict::Ok => {
                ph.lock()
                    .unwrap()
                    .play
                    .as_mut()
                    .unwrap()
                    .checked
                    .insert(key);
            }
            Verdict::Unknown => {
                ph.lock()
                    .unwrap()
                    .play
                    .as_mut()
                    .unwrap()
                    .unvalidated
                    .insert(key);
            }
        }
    }
    match (name, a.first().map(String::as_str)) {
        ("am", Some("start")) => {
            let mut p = ph.lock().unwrap();
            let unlocked = p.unlocked();
            let has_store = p.packages.iter().any(|x| x.name == VENDING);
            let via_store = a.windows(2).any(|w| w[0] == "-p" && w[1] == VENDING);
            let pkg = market_package(&a).filter(|_| via_store)?;
            let play = p.play.as_mut().unwrap();
            if !has_store {
                drop(p);
                return Some(
                    sink.err(b"Error: Activity not started, unable to resolve Intent { act=android.intent.action.VIEW }\n")
                        .map(|()| 0),
                );
            }
            play.opens.push(pkg.clone());
            if unlocked {
                let prev = play
                    .current
                    .take()
                    .or_else(|| play.background.take())
                    .filter(|p| *p != pkg);
                play.background = None;
                play.stale_ui = if prev.is_some() {
                    play.stale_on_open
                } else {
                    0
                };
                play.open_lag = if prev.is_some() { play.lag_on_open } else { 0 };
                play.prev = prev;
                play.current = Some(pkg.clone());
                play.sheet_up = None;
                play.dumps = 0;
            }
            drop(p);
            // (ActivityManagerShellCommand: "Starting: " and the intent
            // as Intent.toString prints it, on stdout)
            Some(
                sink.out(
                    format!("Starting: Intent {{ act=android.intent.action.VIEW dat=market://details?id={pkg} flg=0x10008000 pkg=com.android.vending }}\n")
                        .as_bytes(),
                )
                .map(|()| 0),
            )
        }
        ("am", Some("force-stop")) if a.last().map(String::as_str) == Some(VENDING) => {
            let mut p = ph.lock().unwrap();
            let play = p.play.as_mut().unwrap();
            play.force_stops += 1;
            if play.stop_ends_download {
                play.pending = None;
            }
            play.current = None;
            play.background = None;
            play.sheet_up = None;
            Some(Ok(0))
        }
        ("dumpsys", Some("activity")) if a.get(1).map(String::as_str) == Some("activities") => {
            let text = {
                let mut p = ph.lock().unwrap();
                let unlocked = p.unlocked();
                p.play.as_mut().unwrap().activities_text(unlocked)
            };
            Some(sink.out(text.as_bytes()).map(|()| 0))
        }
        ("dumpsys", Some("window")) if a.get(1).map(String::as_str) == Some("windows") => {
            let text = {
                let mut p = ph.lock().unwrap();
                let unlocked = p.unlocked();
                p.play.as_mut().unwrap().focus_text(unlocked)
            };
            Some(sink.out(text.as_bytes()).map(|()| 0))
        }
        ("input", Some("tap")) => {
            let (x, y) = (
                a.get(1).and_then(|v| v.parse().ok()).unwrap_or(-1),
                a.get(2).and_then(|v| v.parse().ok()).unwrap_or(-1),
            );
            let mut p = ph.lock().unwrap();
            let unlocked = p.unlocked();
            p.play.as_mut().unwrap().tap(x, y, unlocked);
            None
        }
        ("input", Some("keyevent")) => {
            let k = a.get(1).cloned().unwrap_or_default();
            ph.lock().unwrap().play.as_mut().unwrap().key(&k);
            None
        }
        ("pm", Some("uninstall")) => {
            // (gone from the phone: the page shows Install again)
            let pkg = a.last().cloned().unwrap_or_default();
            let mut p = ph.lock().unwrap();
            let play = p.play.as_mut().unwrap();
            play.delivered.retain(|d| *d != pkg);
            play.uninstalled.push(pkg);
            None
        }
        ("pm", Some("path")) => {
            let pkg = a.last().cloned().unwrap_or_default();
            let mut p = ph.lock().unwrap();
            let play = p.play.as_mut().unwrap();
            let done = match play.pending.as_mut() {
                Some((n, left, _)) if *n == pkg => {
                    *left = left.saturating_sub(1);
                    *left == 0
                }
                _ => false,
            };
            if play.lock_during_download && play.pending.is_some() {
                // (the screen times out in the middle of the download)
                play.lock_during_download = false;
                if let Some(k) = p.keyguard.as_mut() {
                    k.screen_on = false;
                    k.showing = true;
                }
            }
            let play = p.play.as_mut().unwrap();
            if done {
                play.pending = None;
                // (a redirect: the page's Install lands another app)
                let (lands, apks) = match play.redirects.get(&pkg) {
                    Some((o, a)) => (o.clone(), a.clone()),
                    None => (
                        pkg.clone(),
                        play.apps
                            .get(&pkg)
                            .map(|x| x.apks.clone())
                            .unwrap_or_default(),
                    ),
                };
                if !apks.is_empty() && p.install_now(apks).is_ok() {
                    p.installers.insert(lands.clone(), VENDING.into());
                    if let Some(t) = p
                        .play
                        .as_ref()
                        .and_then(|x| x.install_time_override.clone())
                    {
                        p.install_times.insert(lands.clone(), t);
                    }
                    if let Some(us) = p
                        .play
                        .as_ref()
                        .and_then(|x| x.also_users.get(&pkg))
                        .cloned()
                        && let Some(a) = p.apps.get_mut(&lands)
                    {
                        for u in us {
                            if !a.users.contains(&u) {
                                a.users.push(u);
                            }
                        }
                    }
                    p.play.as_mut().unwrap().delivered.push(lands);
                    let deps = p
                        .play
                        .as_ref()
                        .and_then(|x| x.with_app.get(&pkg))
                        .cloned()
                        .unwrap_or_default();
                    for (name, dep) in deps {
                        if p.install_now(dep).is_ok() {
                            p.installers.insert(name.clone(), VENDING.into());
                            p.play.as_mut().unwrap().delivered.push(name);
                        }
                    }
                }
            }
            None
        }
        _ => None,
    }
}

/// `uiautomator dump`'s XML while the store is faked: the lock screen's
/// when the phone is locked, else the store's screen. None: the ordinary
/// fake answers.
pub(crate) fn ui_dump(phone: &mut Phone) -> Option<Option<String>> {
    phone.play.as_ref()?;
    if !phone.unlocked() {
        return Some(phone.keyguard.as_ref().and_then(|k| k.ui_dump()));
    }
    let installed = |p: &Phone, c: &str| p.packages.iter().any(|x| x.name == c);
    let cur = phone.play.as_ref().and_then(|p| p.current.clone());
    let is_in = cur.as_deref().is_some_and(|c| installed(phone, c));
    let out = phone.play.as_mut().unwrap().ui_dump(is_in);
    // (someone else installs the app, right after this look at the page)
    let due = phone
        .play
        .as_ref()
        .and_then(|p| p.foreign_install.clone())
        .filter(|(n, _)| phone.play.as_ref().is_some_and(|p| p.dumps >= *n));
    if let Some((_, pkg)) = due {
        let play = phone.play.as_mut().unwrap();
        play.foreign_install = None;
        let apks = play
            .apps
            .get(&pkg)
            .map(|a| a.apks.clone())
            .unwrap_or_default();
        let by_store = phone.play.as_ref().is_some_and(|p| p.foreign_by_store);
        if phone.install_now(apks).is_ok() && by_store {
            phone.installers.insert(pkg.clone(), VENDING.into());
        }
    }
    Some(out)
}

/// The centre of a bounds rectangle of the page (for the tests' own
/// expectations of where a tap must land).
pub fn install_button_centre() -> (i32, i32) {
    centre(PRIMARY)
}

/// The centre of the sheet's button.
pub fn sheet_button_centre() -> (i32, i32) {
    centre(DIALOG_BTN)
}
