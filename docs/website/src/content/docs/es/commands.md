---
title: "Interfaces de comandos"
description: "Elige la interfaz de comandos adecuada de Garcon: comandos con barra del editor de mensajes, comandos escritos por agentes, skills reutilizables o la CLI externa."
---

Elige según quién inicia la operación y dónde se ejecuta.

<h2 id="slash">Comandos con barra del editor de mensajes</h2>

Escribe `/` en el editor de mensajes de una conversación para ver los comandos integrados y los comandos de agente descubiertos. Los comandos integrados de Garcon incluyen borrar el historial mostrado, bifurcaciones, traspasos, redirección del turno activo, etiquetas y prompts diferidos. Las entradas disponibles dependen del modo de chat y de las capacidades de la integración. Consulta la [referencia de comandos con barra](/es/slash-commands/).

<h2 id="composer">Entrada del editor de mensajes</h2>

El texto normal del chat se convierte en un prompt o se une a la cola cuando el agente está ocupado. Los archivos adjuntos y las menciones de archivos añaden contexto. Los fragmentos de texto insertan texto editable; los fragmentos de script se adjuntan.

En un [chat de Shell o Notes](/es/shell/#literal-input) guardado, el editor de mensajes gestiona `/rename`, `/move`, `/tag`, `/in`, `/fork` sin texto adicional y `/clear` con confirmación. Los espacios en blanco iniciales omiten estas acciones. Shell aún puede ejecutar la entrada. **`/in` puede programar un comando sin supervisión.** Revisa los [Prompts programados](/es/schedules/#delayed-shell-commands-and-notes) para ver el trabajo pendiente.

<h2 id="skills">Skills e instrucciones reutilizables</h2>

[Garcon Skills](/es/skills/) enseña a los agentes cómo usar las interfaces de coordinación visibles. Los [fragmentos](/es/snippets/) añaden instrucciones reutilizables al contexto del chat. Instalar una skill no activa comandos del servidor, no concede acceso al espacio de trabajo ni inicia un especialista por sí sola.

<h2 id="agent-commands">Comandos escritos por agentes</h2>

Un asistente en vivo puede solicitar operaciones de [Garcon Script](/es/garcon-script/) como enviar mensajes, iniciar chats hijos y actualizar tickets. Las [reglas de Script](/es/permissions/#script-rules) del ejecutor se aplican igual a los bloques de Script y a los comandos heredados. Consulta [comandos escritos por agentes](/es/agent-commands/) para ver ejemplos.

Para un proceso repetible que involucre varios chats, pasos de Shell o decisiones, [simula un flujo de trabajo](/es/workflows/) antes de iniciar una ejecución en vivo.

<h2 id="results">Resultados e incertidumbre</h2>

Que se acepte la creación no significa que la tarea haya terminado. Conserva la identidad devuelta del chat, el turno o la solicitud, inspecciona el chat hijo visible y espera usando el protocolo correcto. Un resultado perdido no demuestra que la operación fallara. No lances a ciegas un segundo chat hijo después de un tiempo de espera agotado.

<h2 id="cli">CLI externa</h2>

Usa los [flujos de trabajo de la CLI](/es/cli/) para automatizar con scripts contra un controlador en ejecución. `--runtime` selecciona el origen autenticado; `--executor` elige dónde se ejecuta el trabajo nuevo. Los chats iniciados por CLI siguen siendo chats visibles ordinarios. La [referencia completa](/es/cli-reference/) cubre las selecciones, lecturas, escrituras y esperas exactas.
