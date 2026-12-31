---
title: "Archivos y edición"
description: "Explora y edita archivos en el ejecutor seleccionado con guardados que reconocen la revisión, gestión de conflictos y borradores recuperables en el navegador."
---

La vista Archivos explora el sistema de archivos del ejecutor seleccionado dentro de su límite de proyecto configurado. Un archivo en Local no es un archivo subido por el navegador, y una ruta remota no se resuelve en el controlador.

## Explorar y abrir {#browse-and-open}

Abre **Archivos** desde el menú para añadir vistas del espacio de trabajo. Confirma el ejecutor y el directorio, explora el árbol y abre un archivo en el editor. Las vistas de texto, Markdown e imágenes usan el visor correspondiente; las preferencias de ubicación están en **Configuración > Aplicación > Comportamiento**.

Usa la búsqueda de archivos y la navegación del editor en repositorios más grandes. Los listados de directorios y las lecturas están acotados; no se garantiza que un árbol grande o un binario se carguen como un documento de texto sin límite. Las menciones de archivos en el chat usan el mismo contexto de proyecto asociado al ejecutor.

Para mostrar una imagen generada en el chat, pide al agente que guarde un PNG de hasta 4 MiB como `example.png` en la carpeta del proyecto del chat en su ejecutor. Pídele que incluya este Markdown en su respuesta.

```markdown
![Example](example.png)
```

Si la imagen está fuera de la carpeta accesible, pide una copia en el proyecto. Los enlaces `sandbox:` respetan los mismos límites de acceso.

## Editar con seguridad {#edit-safely}

Guarda desde el editor o usa Cmd/Ctrl+S mientras la vista del archivo tiene el foco. Garcon usa guardados que reconocen la revisión para detectar los cambios hechos desde que se leyó el archivo. Si un agente u otra herramienta cambió el archivo, compara el contenido actual antes de sobrescribirlo.

Mantén las ediciones simultáneas en archivos o worktrees separados cuando sea posible. Varios paneles de navegador no aíslan las escrituras sobre el mismo checkout. Un guardado fallido debería dejar tu borrador disponible para revisión en lugar de tratarse como una escritura correcta.

## Recuperación y límites {#recovery-and-boundaries}

La recuperación de borradores de archivos en el navegador es una comodidad, no una copia de seguridad del repositorio. Comprueba las advertencias de recuperación antes de cerrar una pestaña. Tras un guardado con desconexión, actualiza o compara el archivo real antes de reintentar; la escritura puede haberse completado ya.

Si una carpeta no se puede abrir, comprueba el ejecutor de destino, si está listo, la base de proyecto permitida, los enlaces simbólicos y los permisos de la cuenta. Un fallo remoto explícito nunca activa un acceso local a archivos en el controlador. Si el canal de control principal funciona pero fallan los contenidos de los archivos, inspecciona la conexión masiva del ejecutor.

Usa [Git](/es/git/) para inspeccionar el parche final y [terminales](/es/terminals/) para las comprobaciones del proyecto. Un límite de proyecto configurado restringe los servicios de archivos de Garcon; no es aislamiento de procesos para comandos arbitrarios del agente.
