// Testprogramm für den LilyGO T-Dongle-S3 (mit Display).
//
// Klärt eine einzige Frage: Nimmt der Scanner den Dongle als USB-Stick an und
// speichert darauf? Der Dongle reicht dazu die microSD-Karte unverändert als
// USB-Stick durch und zeigt auf dem Display, was der Scanner damit macht.
// Kein WLAN, kein Hochladen.
//
// Bauen: siehe ../README.md

#include <Adafruit_GFX.h>
#include <Adafruit_ST7735.h>
#include <SPI.h>
#include <USB.h>
#include <USBMSC.h>
#include <driver/sdmmc_host.h>
#include <sdmmc_cmd.h>

#if ARDUINO_USB_MODE
#error "USB Mode muss auf USB-OTG (TinyUSB) stehen"
#endif
#if ARDUINO_USB_CDC_ON_BOOT || ARDUINO_USB_MSC_ON_BOOT || ARDUINO_USB_DFU_ON_BOOT
#error "CDC, MSC und DFU on Boot müssen aus sein: Der Scanner soll nur einen Stick sehen"
#endif

// Anschlüsse laut Hersteller (github.com/Xinyuan-LilyGO/T-Dongle-S3)
constexpr gpio_num_t SD_CLK = GPIO_NUM_12, SD_CMD = GPIO_NUM_16, SD_D0 = GPIO_NUM_14,
                     SD_D1 = GPIO_NUM_17, SD_D2 = GPIO_NUM_21, SD_D3 = GPIO_NUM_18;
constexpr int LCD_MOSI = 3, LCD_SCLK = 5, LCD_CS = 4, LCD_DC = 2, LCD_RST = 1;
constexpr int LCD_LICHT = 38;  // leuchtet bei LOW
constexpr int TASTE = 0;

constexpr uint32_t SEKTOR = 512;
constexpr uint32_t RUHE_MS = 5000;  // so lange nichts geschrieben = fertig

SPIClass spi(FSPI);
Adafruit_ST7735 lcd(&spi, LCD_CS, LCD_DC, LCD_RST);
USBMSC msc;

sdmmc_card_t karte;
bool karteDa = false;
const char *dateisystem = "?";

// Vom USB-Task geschrieben, von loop() nur gelesen.
volatile bool verbunden = false;
volatile bool schlaeft = false;
volatile uint32_t gelesen = 0;      // Sektoren
volatile uint32_t geschrieben = 0;  // Sektoren
volatile uint32_t fehler = 0;
volatile uint32_t ersterSchreibzugriff = 0;   // des laufenden Schreibvorgangs
volatile uint32_t letzterSchreibzugriff = 0;
volatile uint32_t vorgangSektoren = 0;

bool karteStarten() {
  sdmmc_host_t host = SDMMC_HOST_DEFAULT();
  host.max_freq_khz = SDMMC_FREQ_HIGHSPEED;
  sdmmc_slot_config_t slot = SDMMC_SLOT_CONFIG_DEFAULT();
  slot.width = 4;
  slot.clk = SD_CLK;
  slot.cmd = SD_CMD;
  slot.d0 = SD_D0;
  slot.d1 = SD_D1;
  slot.d2 = SD_D2;
  slot.d3 = SD_D3;
  slot.flags |= SDMMC_SLOT_FLAG_INTERNAL_PULLUP;

  if (sdmmc_host_init() != ESP_OK) return false;
  if (sdmmc_host_init_slot(host.slot, &slot) == ESP_OK && sdmmc_card_init(&host, &karte) == ESP_OK &&
      karte.csd.sector_size == SEKTOR) {
    return true;
  }
  sdmmc_host_deinit();
  return false;
}

// Nur zur Anzeige: Viele Geräte verstehen kein exFAT.
const char *dateisystemLesen() {
  static uint8_t s[SEKTOR] __attribute__((aligned(4)));
  if (sdmmc_read_sectors(&karte, s, 0, 1) != ESP_OK) return "?";
  for (int versuch = 0; versuch < 2; versuch++) {
    if (!memcmp(s + 3, "EXFAT   ", 8)) return "exFAT";
    if (!memcmp(s + 3, "NTFS    ", 8)) return "NTFS";
    if (!memcmp(s + 82, "FAT32   ", 8)) return "FAT32";
    if (!memcmp(s + 54, "FAT16   ", 8)) return "FAT16";
    if (versuch) break;
    // Kein Dateisystem am Anfang: erste Partition ansehen.
    const uint8_t *p = s + 446 + 8;
    uint32_t start = p[0] | p[1] << 8 | p[2] << 16 | (uint32_t)p[3] << 24;
    if (s[510] != 0x55 || s[511] != 0xAA || !start || start >= karte.csd.capacity) break;
    if (sdmmc_read_sectors(&karte, s, start, 1) != ESP_OK) break;
  }
  return "unbekannt";
}

bool imBereich(uint32_t lba, uint32_t offset, uint32_t bytes) {
  uint32_t anzahl = bytes / SEKTOR;
  return offset == 0 && bytes % SEKTOR == 0 && lba < karte.csd.capacity && anzahl <= karte.csd.capacity - lba;
}

int32_t beimLesen(uint32_t lba, uint32_t offset, void *puffer, uint32_t bytes) {
  if (!imBereich(lba, offset, bytes) || sdmmc_read_sectors(&karte, puffer, lba, bytes / SEKTOR) != ESP_OK) {
    fehler = fehler + 1;
    return -1;
  }
  gelesen = gelesen + bytes / SEKTOR;
  return bytes;
}

int32_t beimSchreiben(uint32_t lba, uint32_t offset, uint8_t *puffer, uint32_t bytes) {
  uint32_t jetzt = millis();
  if (!imBereich(lba, offset, bytes) || sdmmc_write_sectors(&karte, puffer, lba, bytes / SEKTOR) != ESP_OK) {
    fehler = fehler + 1;
    return -1;
  }
  if (geschrieben == 0 || jetzt - letzterSchreibzugriff > RUHE_MS) {
    ersterSchreibzugriff = jetzt;
    vorgangSektoren = 0;
  }
  vorgangSektoren = vorgangSektoren + bytes / SEKTOR;
  geschrieben = geschrieben + bytes / SEKTOR;
  letzterSchreibzugriff = millis();
  return bytes;
}

void beiUsbEreignis(void *, esp_event_base_t, int32_t id, void *) {
  switch (id) {
    case ARDUINO_USB_STARTED_EVENT: verbunden = true; schlaeft = false; break;
    case ARDUINO_USB_STOPPED_EVENT: verbunden = false; break;
    case ARDUINO_USB_SUSPEND_EVENT: schlaeft = true; break;
    case ARDUINO_USB_RESUME_EVENT: schlaeft = false; break;
  }
}

// Fester Platz je Zeile, mit Leerzeichen aufgefüllt: So flackert nichts.
void zeile(int y, int groesse, uint16_t farbe, const char *text) {
  char voll[27];
  snprintf(voll, sizeof voll, "%-26s", text);
  voll[160 / (6 * groesse)] = 0;
  lcd.setTextSize(groesse);
  lcd.setTextColor(farbe, ST77XX_BLACK);
  lcd.setCursor(0, y);
  lcd.print(voll);
}

void menge(char *ziel, size_t platz, const char *name, uint32_t sektoren) {
  if (sektoren < 2 * 10240) {
    snprintf(ziel, platz, "%s %lu KB", name, (unsigned long)(sektoren / 2));
  } else {
    snprintf(ziel, platz, "%s %.1f MB", name, sektoren / 2048.0);
  }
}

void anzeigen() {
  char t[40];
  uint32_t geschriebenJetzt = geschrieben;
  uint32_t letzter = letzterSchreibzugriff;
  bool laeuft = geschriebenJetzt && millis() - letzter < RUHE_MS;

  zeile(0, 1, ST77XX_CYAN, "Scanner-Test 1");

  if (!karteDa) {
    zeile(16, 2, ST77XX_RED, "KEINE KARTE");
    zeile(40, 1, ST77XX_WHITE, "microSD einlegen und");
    zeile(52, 1, ST77XX_WHITE, "Dongle neu einstecken");
    return;
  }

  if (fehler) zeile(16, 2, ST77XX_RED, "FEHLER");
  else if (laeuft) zeile(16, 2, ST77XX_YELLOW, "SCHREIBT ...");
  else if (geschriebenJetzt) zeile(16, 2, ST77XX_GREEN, "GESPEICHERT");
  else if (!verbunden) zeile(16, 2, ST77XX_WHITE, "WARTE ...");
  else if (gelesen) zeile(16, 2, ST77XX_GREEN, "ERKANNT");
  else zeile(16, 2, ST77XX_WHITE, "VERBUNDEN");

  snprintf(t, sizeof t, "Karte %.1f GB %s", karte.csd.capacity / 2.0 / 1e6 * 1.024, dateisystem);
  zeile(38, 1, strcmp(dateisystem, "FAT32") ? ST77XX_ORANGE : ST77XX_WHITE, t);
  menge(t, sizeof t, "Gelesen", gelesen);
  zeile(49, 1, ST77XX_WHITE, t);
  menge(t, sizeof t, "Geschrieben", geschriebenJetzt);
  zeile(60, 1, ST77XX_WHITE, t);

  if (fehler) {
    snprintf(t, sizeof t, "Fehler: %lu", (unsigned long)fehler);
  } else if (geschriebenJetzt) {
    uint32_t dauer = letzter - ersterSchreibzugriff;
    snprintf(t, sizeof t, "%lu KB/s%s", (unsigned long)(dauer ? vorgangSektoren * 500ULL / dauer : 0),
             schlaeft ? ", USB schlaeft" : "");
  } else {
    snprintf(t, sizeof t, "%s", schlaeft ? "USB schlaeft" : "");
  }
  zeile(71, 1, fehler ? ST77XX_RED : ST77XX_WHITE, t);
}

void setup() {
  pinMode(TASTE, INPUT_PULLUP);
  pinMode(LCD_LICHT, OUTPUT);
  digitalWrite(LCD_LICHT, HIGH);
  spi.begin(LCD_SCLK, -1, LCD_MOSI, LCD_CS);
  lcd.initR(INITR_MINI160x80_PLUGIN);
  lcd.setRotation(1);
  lcd.setTextWrap(false);
  lcd.fillScreen(ST77XX_BLACK);
  digitalWrite(LCD_LICHT, LOW);

  karteDa = karteStarten();
  if (karteDa) {
    dateisystem = dateisystemLesen();
    msc.vendorID("Buero");
    msc.productID("Scanner-Stick");
    msc.productRevision("1");
    msc.onRead(beimLesen);
    msc.onWrite(beimSchreiben);
    msc.mediaPresent(true);
    msc.begin(karte.csd.capacity, SEKTOR);

    // Wie ein gewöhnlicher Stick: Die Klasse steht nur an der Schnittstelle.
    // Voreingestellt wäre ein Mehrfachgerät, das einfache Geräte ablehnen könnten.
    USB.usbClass(0);
    USB.usbSubClass(0);
    USB.usbProtocol(0);
    USB.manufacturerName("Buero");
    USB.productName("Scanner-Stick");
    USB.onEvent(beiUsbEreignis);
    USB.begin();
  }
}

void loop() {
  static bool gedrueckt = false;
  static uint8_t drehung = 1;
  bool jetzt = digitalRead(TASTE) == LOW;
  if (jetzt && !gedrueckt) {  // Anzeige auf den Kopf stellen
    drehung = drehung == 1 ? 3 : 1;
    lcd.setRotation(drehung);
    lcd.fillScreen(ST77XX_BLACK);
  }
  gedrueckt = jetzt;
  anzeigen();
  delay(200);
}
