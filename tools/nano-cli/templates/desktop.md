# {name}

**Nano OS does not offer windows to applications yet.** This project builds, packages and runs in the terminal; it draws nothing.

```powershell
nano package
nano run
```

In Nano OS: `nano install /0/{name}_0.1.0.nano` and `nano run {name}`.

---

**Nano OS aún no ofrece ventanas a las aplicaciones.** Este proyecto compila, se
empaqueta y se ejecuta en la terminal; no dibuja nada ni finge hacerlo.

Lo que falta en el sistema antes de poder escribir la interfaz:

- Crear y cerrar una ventana, y presentar un búfer de píxeles en ella.
- Recibir eventos de teclado, ratón y ventana.
- Que el escritorio ejecute la aplicación sin esperar a que termine.
- Controles (botones, texto) como biblioteca sobre lo anterior.
