# Scanner-Stick

Ein LilyGO T-Dongle-S3 (mit Display) steckt als USB-Stick im Scanner (Brother
ADS-1300) und soll die Scans per WLAN nach Büro hochladen.

Bisher gibt es nur das Testprogramm `usb-test`. Es klärt, ob der Scanner den
Dongle als Stick annimmt: Die microSD-Karte erscheint als USB-Stick, das Display
zeigt, was der Scanner damit macht. Es lädt noch nichts hoch.

## Aufspielen (Windows, Chrome oder Edge)

1. Am Dongle die Taste gedrückt halten, in den PC stecken, Taste loslassen.
   Das Display bleibt dabei dunkel.
2. <https://espressif.github.io/esptool-js/> öffnen, unter „Program“ auf
   „Connect“ klicken und den Anschluss „USB JTAG/serial debug unit“ wählen.
3. Als „Flash Address“ `0x0` eintragen, `scanner-stick-test.bin` auswählen und
   „Program“ klicken.
4. Dongle abziehen und **ohne** gedrückte Taste wieder einstecken.

## Testen

1. microSD-Karte (bis 32 GB, FAT32) einlegen, bevor der Dongle Strom bekommt.
2. Zuerst am PC: Er muss als Laufwerk erscheinen. Eine Datei darauf kopieren,
   auswerfen, neu einstecken und die Datei wieder öffnen.
3. Dann am Scanner: einstecken, warten, bis „ERKANNT“ erscheint, und auf den
   Stick scannen. Nach „GESPEICHERT“ den Dongle am PC prüfen: Lässt sich das PDF
   öffnen?

| Anzeige | Bedeutung |
| --- | --- |
| KEINE KARTE | Karte fehlt oder ist nicht lesbar |
| WARTE ... | Strom ist da, aber kein Gerät spricht den Dongle an |
| VERBUNDEN | Als USB-Gerät angemeldet, Inhalt noch nicht gelesen |
| ERKANNT | Das Gerät hat den Inhalt des Sticks gelesen |
| SCHREIBT ... | Es wird gerade gespeichert |
| GESPEICHERT | Seit 5 Sekunden wird nichts mehr geschrieben |
| FEHLER | Lesen oder Schreiben auf der Karte ist fehlgeschlagen |

Die Taste dreht die Anzeige um 180 Grad.

## Selbst bauen

Arduino mit „esp32“ von Espressif (4.0.0) und den Bibliotheken „Adafruit GFX
Library“, „Adafruit ST7735 and ST7789 Library“ und „Adafruit BusIO“:

```bash
arduino-cli compile --output-dir build -b esp32:esp32:esp32s3:USBMode=default,CDCOnBoot=default,MSCOnBoot=default,DFUOnBoot=default,FlashSize=16M,PartitionScheme=app3M_fat9M_16MB,PSRAM=disabled scanner-stick/usb-test
```

`build/usb-test.ino.merged.bin` gehört an Adresse `0x0`.
