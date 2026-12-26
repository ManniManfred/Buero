# Modelle zum Lesen von Handschrift

Beide sind unverändert übernommen und stecken im Serverprogramm (siehe `src/handwriting.rs`).

| Datei | Herkunft | Lizenz |
|---|---|---|
| `handschrift.onnx` | [DE·HTR v2](https://huggingface.co/naeyn/de-htr-web-v2) (`model.onnx`) von naeyn: liest eine Zeile moderner deutscher Handschrift | Apache-2.0 |
| `zeilen.onnx` | [PaddleOCR](https://github.com/PaddlePaddle/PaddleOCR) (`PP-OCRv6_det_small`, ONNX-Fassung aus [RapidOCR](https://github.com/RapidAI/RapidOCR) 3.10.1): findet Textzeilen | Apache-2.0 |

DE·HTR wurde trainiert mit „ScaDS.AI German Line- and Word-Level Handwriting“ (Burghardt, Alzin, Nestler u. a.,
ScaDS.AI / Universität Leipzig, [DOI 10.5281/zenodo.18301532](https://doi.org/10.5281/zenodo.18301532), CC BY 4.0) und
[fhswf/german_handwriting](https://huggingface.co/datasets/fhswf/german_handwriting) (AFL-3.0).

`beispiel.jpg` (nur für Tests): Ausschnitt einer Seite aus „ScaDS.AI German Handwriting“, ganze Seiten
([DOI 10.5281/zenodo.18283705](https://doi.org/10.5281/zenodo.18283705), Burghardt, Nestler, ScaDS.AI), CC BY 4.0,
zugeschnitten und neu komprimiert.
