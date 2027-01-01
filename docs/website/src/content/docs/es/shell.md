---
title: "Chats de Shell y Notes"
description: "Ejecuta comandos de shell registrados o conserva notas simples y en Markdown en Garcon, con límites claros sobre el estado de los procesos y el uso de modelos."
---

Shell ofrece conversaciones de comando y resultado sin un proveedor de modelos. Los modos Notes usan la misma vista del historial para texto sin formato o Markdown sanitizado. Ambos siguen perteneciendo a un ejecutor y a un proyecto.

## Seleccionar un modo {#select-a-mode}

Crea un chat nuevo, elige Shell y luego elige Sh, Bash, Zsh, Fish, Notes o Notes (Markdown) del catálogo disponible. Los shells de comandos se descubren en el PATH del ejecutor. Linux y macOS anuncian Shell; los ejecutores de Windows no lo hacen.

Cambiar de modo requiere un chat inactivo sin entrada de usuario ni de control en cola. Esto evita que texto encolado como nota se convierta en un comando ejecutable.

## Semántica de los comandos {#command-semantics}

Cada envío inicia un proceso nuevo. Solo su directorio de trabajo confirmado continúa al comando siguiente. Las variables, los export, los alias, las funciones, las opciones del shell y los entornos activados no persisten. Pon los comandos dependientes en un único envío multilínea.

```sh
cd packages/api
export TEST_MODE=focused
bun test
```

Los cambios en el sistema de archivos persisten con normalidad. En cada invocación se carga la configuración de los shells sin inicio de sesión; la configuración que depende del terminal puede comportarse de otro modo a través de tuberías. Usa un [terminal interactivo](/es/terminals/) para programas que requieren una TTY.

Stdout y stderr aparecen después de que el proceso termina y se drena la salida, no como salida en vivo. Antepón `/md ` o `/markdown ` a un comando para renderizar stdout como Markdown sanitizado; stderr permanece literal. Los enlaces relativos hacen referencia al directorio inicial del comando.

## Entrada literal {#literal-input}

En los chats guardados de Shell y Notes, Garcon gestiona estas acciones del editor de mensajes sin enviar el texto del comando al ejecutor.

- `/rename TITLE`, `/move top`, `/move bottom`, `/tag add TAGS` y `/tag rm TAGS` organizan el chat.
- `/fork` sin más texto copia el historial conservado sin enviar entrada. `/clear` sin más texto pide confirmación antes de borrar el historial mostrado.
- `/in 5m pwd` guarda una [entrada diferida](/es/schedules/#delayed-shell-commands-and-notes). En Shell, deja un comando pendiente que puede ejecutarse sin supervisión. En Notes, programa el texto como una nota.

Estas acciones se ejecutan en el controlador y pueden funcionar mientras el ejecutor está sin conexión si sus capacidades son conocidas. Usa minúsculas al principio de la primera línea, seguidas de espacios en blanco ASCII o del final de la entrada. Tras `/fork` o `/clear` solo puede haber espacios en blanco. Las formas como `/fork text` y `/clear argument` pasan literalmente.

**Empieza con un espacio para omitir las acciones del editor de mensajes.** En Notes, el espacio permanece en la nota. En Shell, el shell sigue interpretando la entrada como un comando. La entrada por CLI, la entrada inicial automática, la salida impresa y la recarga nunca activan estas acciones del editor de mensajes.

El editor de mensajes no descubre comandos del proveedor ni skills en estos modos. Garcon conserva las menciones de archivos tal como las escribes y no añade prompts ni scripts automáticamente. Los archivos adjuntos están desactivados. Revisa los prompts insertados y el texto mejorado antes de ejecutarlos.

## Notes {#notes}

Notes guarda el texto exacto enviado sin iniciar un proceso de shell, cargar archivos de inicio ni producir una respuesta del asistente. El formato se guarda por mensaje, por lo que cambiar de modo no cambia el estilo de las notas anteriores. Copiar devuelve el texto original de la nota.

Notes no es un bloc de notas sin conexión: el ejecutor y el proyecto siguen siendo necesarios. La generación automática de títulos puede enviar la primera nota al modelo de IA configurado cuando está activada. Revisa los ajustes de **Automatización** si pretendes que las notas queden completamente fuera de las solicitudes a modelos.

## Detener, bifurcar y traspasar {#stop-fork-and-handoff}

Detener se hace en la medida de lo posible y no revierte los efectos en el sistema de archivos. Inspecciona el estado real tras un comando incierto. Las bifurcaciones de Shell copian el historial y el directorio sin ejecutar los comandos copiados. Shell puede hacer un traspaso a un agente de IA; los traspasos hacia Shell se rechazan. Su `/compact` no ofrece compactación nativa de IA.
