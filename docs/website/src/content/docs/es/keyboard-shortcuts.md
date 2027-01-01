---
title: "Atajos de teclado"
description: "Consulta y personaliza los atajos del espacio de trabajo, del chat y del editor de Garcon, incluidos los modificadores específicos de plataforma y los contextos superpuestos."
---

Abre **Configuración > Aplicación > Atajos de teclado** para cambiar o desactivar una asignación. Los atajos dependen del contexto activo del espacio de trabajo, del chat o del archivo. Asignar una combinación superpuesta desasigna la acción que está en conflicto; restablecer usa el valor predeterminado actual.

`Primary` más abajo significa Cmd en macOS y Ctrl en las demás plataformas. Las asignaciones explícitas con Ctrl siguen siendo Ctrl en macOS. Los atajos del navegador y del sistema operativo pueden interceptar combinaciones antes de que Garcon las reciba.

## Espacio de trabajo y chat {#workspace-and-chat}

| Acción | Predeterminado |
| --- | --- |
| Paleta de comandos | Primary+P |
| Búsqueda en la barra lateral | Primary+S en contexto de chat |
| Nuevo chat | Ctrl+N |
| Editor de mensajes ampliado | Ctrl+Shift+E |
| Cambiar nombre del chat | Ctrl+R |
| Eliminar chat | Ctrl+Shift+D |
| Pestaña anterior / siguiente | Ctrl+Shift+J / Ctrl+Shift+L |
| Chat de arriba / de abajo | Ctrl+Shift+P / Ctrl+Shift+N |
| Alternar el foco entre ventanas | Ctrl+Shift+O |
| Activar o desactivar la pantalla completa de la ventana | Ctrl+Shift+F |
| Configuración | Primary+, |
| Media página arriba / abajo | Ctrl+U / Ctrl+D |
| Copiar / Pegar | Sin asignar |

## Editor de archivos {#file-editor}

| Acción | Predeterminado |
| --- | --- |
| Guardar | Primary+S |
| Buscar | Primary+F |
| Reemplazar | Primary+Alt+F |
| Ir a la línea | Primary+Alt+G |
| Corchete coincidente | Primary+Shift+Backslash |
| Aumentar / reducir sangría | Primary+] / Primary+[ |
| Alternar comentario | Primary+/ |
| Duplicar línea arriba / abajo | Alt+Shift+Up / Alt+Shift+Down |
| Mover línea arriba / abajo | Alt+Up / Alt+Down |
| Eliminar línea | Primary+Shift+K |
| Archivo anterior / siguiente | Alt+Left / Alt+Right |

En macOS, los valores predeterminados de retroceder y avanzar en archivos son Ctrl+- y Ctrl+Shift+-. Alt se etiqueta como Option en macOS. Guardar archivo y Buscar en la barra lateral pueden compartir Primary+S porque sus contextos son distintos.

## Personalizar con seguridad {#customize-safely}

Selecciona una acción en Atajos de teclado y graba la combinación de teclas deseada. Las asignaciones requieren un modificador o una tecla de función; la escritura normal debe seguir disponible en los editores de texto. Inspecciona cualquier asignación desplazada antes de aceptar el cambio. Desactiva explícitamente una acción si su atajo del navegador te resulta más útil.

Las preferencias pertenecen a este navegador. Otro navegador u otro dispositivo puede usar atajos distintos. La búsqueda de Configuración puede ayudar a localizar los controles de interfaz y de teclado sin cambiar los agentes ni la configuración de ejecución del servidor.

**Copiar** y **Pegar** empiezan sin asignar. Cmd+C, Cmd+V, Ctrl+C y Ctrl+V siguen funcionando sea cual sea la asignación. Copiar copia la selección actual, también en el terminal. Pegar necesita la app de iPad o una página servida por HTTPS; cuando no hay ninguna de las dos, Configuración lo indica. Un editor de archivos en modo Vim se reserva Ctrl+C y Ctrl+V.
