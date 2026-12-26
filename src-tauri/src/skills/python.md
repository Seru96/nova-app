---
name: python
description: Programa de Python para el ordenador, como una orden de terminal, un script que trata archivos o datos, o un pequeño servidor.
---
Archivos: `main.py` para empezar, módulos con nombres claros y `test_*.py` con las pruebas.

- Usa solo la biblioteca estándar: `argparse`, `json`, `csv`, `sqlite3`, `pathlib`, `http.server`. No hace falta instalar nada.
- `main.py` termina con `if __name__ == "__main__": main()`. Importarlo no debe hacer nada.
- Separa las funciones que calculan de las que leen, escriben o preguntan.
- Abre los textos con `encoding="utf-8"` y usa `pathlib`.
- Si falta un archivo o un dato está mal, explica qué hacer en una frase y termina con código 1. No enseñes la traza.
- Prueba con `unittest`. Los archivos de las pruebas van en `tempfile.TemporaryDirectory()`. Nada de `input()` ni de servidores que se queden esperando.
- Se comprueba con `python3 -m unittest`.
- Escribe un `LEEME.md` corto con cómo se usa y un ejemplo.
