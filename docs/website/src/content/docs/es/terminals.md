---
title: "Terminales"
description: "Abre terminales interactivos en el ejecutor Local o en ejecutores remotos y comprende las credenciales del shell, los directorios de trabajo y la vida útil del terminal."
---

Los terminales son shells interactivos en un ejecutor. Úsalos para pruebas, compilaciones, flujos de inicio de sesión y comandos que necesitan un terminal real en lugar de un único envío en un chat de Shell.

## Abrir un terminal {#open-a-terminal}

Abre Terminal desde el menú para añadir vistas de una ventana del espacio de trabajo o desde el lanzador de terminales. Selecciona el host y confirma la etiqueta del destino antes de escribir. Un terminal remoto se ejecuta con los privilegios y las herramientas instaladas de la cuenta del worker.

En un teléfono, elige **Abrir terminal** en el menú del chat. Vuelve a un terminal en ejecución en el ejecutor del chat, o inicia uno allí en el directorio del chat. Para iniciar un terminal en otro host, usa **+** en la barra de herramientas del terminal.

Coloca el terminal junto al chat o a la vista de Git. Usa varios terminales para trabajos largos separados, manteniendo visibles sus etiquetas de equipo y directorio. Las sesiones de terminal no son turnos de agentes de programación y no usan un modelo de proveedor de API.

## Configuración y credenciales {#configuration-and-credentials}

En hosts Unix, el ejecutor que ejecuta el terminal usa `GARCON_TERMINAL_SHELL`, y si no está definida recurre a `SHELL` y luego a `/bin/bash`. Define la variable en el entorno del controlador para el Local gestionado y por separado en el entorno de cada worker remoto. Los ejecutores de Windows usan `powershell.exe`.

Un terminal de Docker ve el sistema de archivos y las cadenas de herramientas del contenedor; instala los entornos de lenguaje que falten en la imagen en lugar de asumir que las herramientas del host están disponibles.

Los inicios de sesión de proveedores y de Git realizados en un terminal pertenecen a esa cuenta de ejecución. No pegues una credencial de conexión al controlador en un comando o transcripción visible para el agente. El acceso a la CLI del lado del worker requiere sus [permisos de CLI del ejecutor](/es/permissions/#keep-boundaries-explicit) separados.

## Ciclo de vida {#lifecycle}

Cerrar una vista, desconectar un navegador, cerrar sesión, detener un agente y terminar un proceso de terminal son acciones distintas. La pérdida de autenticación del navegador desconecta las suscripciones; no garantiza detener el trabajo admitido ni los procesos de shell.

Un terminal remoto puede sobrevivir a un reinicio del controlador mientras su worker siga vivo. El reinicio de un worker pierde sus PTY en vivo. No uses el historial de desplazamiento del terminal como único registro de un trabajo crítico; guarda los registros donde se ejecuta el trabajo e inspecciona el estado de los procesos tras volver a conectar.

## ¿Chat de Shell o terminal? {#shell-chat-or-terminal}

Elige un terminal para herramientas interactivas, variables de shell persistentes y salida en vivo. Elige un [chat de Shell](/es/shell/) para turnos registrados de comando y resultado, procesos nuevos por comando y notas simples o en Markdown. Los chats de Shell conservan el directorio de trabajo confirmado, no un entorno de shell interactivo completo.
