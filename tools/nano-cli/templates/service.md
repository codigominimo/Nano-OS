# {name}

Service skeleton: start, requests, errors and controlled stop. **It is not a background service yet**: one application runs at a time, in the foreground.

```powershell
nano package
nano run
```

In Nano OS: `nano install /0/{name}_0.1.0.nano` and `nano run {name}`.

---

Esqueleto de servicio: arranque, peticiones, errores y parada controlada.

**No es todavía un servicio en segundo plano.** Nano OS ejecuta una sola
aplicación a la vez, en primer plano, y las peticiones se teclean.

Falta en el sistema: ejecución en segundo plano, arranque y parada desde el
gestor, IPC entre aplicaciones y temporizadores.
