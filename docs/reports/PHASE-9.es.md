# Fase 9 — inferencia de IA

[English](PHASE-9.md) · **Castellano**

> Informe de cuando se cerró la fase. El estado actual está en la [hoja de ruta](../ROADMAP.es.md) y en [hardware](../HARDWARE.es.md).

## Entregado

- `nano-ai`: lector GGUF y modelos Llama en `f32`, en CPU. `no_std`, sin `unsafe`, sin reservas de memoria y sin dependencias; trae su propia exponencial, raíz, seno y coseno.
- Tokenizador estilo SentencePiece y elección del token más probable (sin muestreo).
- Llamada `MODEL_OPEN`: copia el modelo del medio de arranque a páginas de solo lectura de un único proceso (ABI versión 4).
- Programa `storyteller` fuera del kernel y macromódulo `ai` (`logger` + `storyteller`). El instalador copia el modelo al disco.

## Modelo

No se distribuye con el código. Descarga [`stories260K.gguf`](https://huggingface.co/ggml-org/models/tree/main/tinyllamas) (1 185 376 bytes) en `models/`. SHA-256: `270cba1bd5109f42d03350f60406024560464db173c0e387d91f0426d3bd256d`. Su licencia no se ha comprobado.

Es un modelo diminuto que continúa cuentos en inglés. No responde preguntas.

## Uso

```powershell
cargo xtask ai
```

## Pruebas ejecutadas (QEMU 11.1.0, q35, 256 MiB, TCG)

`cargo xtask test`: código de salida 0. `cargo clippy -- -D warnings` (host y UEFI): sin avisos.

| Prueba | Comprueba |
|---|---|
| `nano-ai` (4) | GGUF mínimo, tokenizador, límites; archivos truncados o alterados sin pánico; el modelo real |
| `ai::installs-with-its-model` | Instala el macromódulo y el modelo en un disco vacío |
| `ai::same-story-as-the-host` | Desde ese disco, el texto es igual al que genera el host |
| `ai::without-model` | Sin modelo, el programa lo dice y el arranque termina |

Sin el archivo del modelo, las pruebas que lo necesitan se omiten y lo indican. La salida no se ha comparado con otra implementación (llama.cpp).

## Presupuesto medido

| Concepto | Bytes |
|---|---|
| Archivo del modelo | 1 185 376 |
| Copias en RAM mientras genera (cargador y proceso) | 2 370 752 |
| Memoria de trabajo usada, 80 posiciones | 107 856 |
| Memoria de trabajo reservada en el programa | 196 608 |
| Programa `storyteller` | 20 992 |

Las 80 posiciones tardan unos 0,7 s en TCG (`model.elapsed_ms` entre 700 y 740). No se ha medido en hardware ni con virtualización.

Sin IA: EFI 147 968 bytes (fase 8: 146 944), ISO 206 848, RAM libre 254 468 KiB (igual), `boot.kernel_us` mediana 56 795 (50 274–60 186). ISO idéntica tras `cargo clean` (SHA-256 `32ED638F…91C884`).

## Cambios que afectan a todo

- La pila de cada proceso pasa de 16 a 32 KiB.
- El proceso que abre el modelo puede usar 60 s de CPU en vez de 1 s.

## Límites

- El principio del cuento es fijo: no hay entrada de texto.
- Solo Llama en `f32`, hasta 8 capas; sin pesos cuantizados.
- El cargador UEFI rechaza archivos de más de 4 MiB y el volumen FAT12 ronda los 2 MiB: un modelo mayor exige leerlo desde disco.
- El modelo no va firmado, a diferencia de los paquetes.
