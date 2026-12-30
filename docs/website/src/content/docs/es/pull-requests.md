---
title: "Pull requests"
description: "Explora los pull requests abiertos de un proyecto, lee checks, diffs y comentarios existentes, y automatiza las revisiones con un flujo de trabajo."
---

La vista de pull requests es de solo lectura. Enumera los pull requests abiertos de un proyecto y muestra los checks, el diff, el estado de revisión y los comentarios existentes de cada uno. Garcon no tiene conexiones de repositorios, revisiones automáticas ni disparadores de pull requests, y esta vista nunca comenta ni publica.

## Abrir un proyecto {#open-a-project}

Selecciona un chat o un proyecto en [Git](/es/git/) y elige **Abrir PRs** en el menú del chat actual. También puedes abrir **Pull requests** desde el menú para añadir vistas de la ventana. La vista sigue el proyecto seleccionado en su ejecutor y lee el repositorio con la sesión de `gh` de ese ejecutor, por lo que no hay nada que conectar ni configurar.

Ese ejecutor necesita tener `gh` instalado y con sesión iniciada bajo la cuenta que ejecuta Garcon, y el checkout debe existir allí. Un proyecto en un ejecutor remoto permanece en ese ejecutor. Para ver otro proyecto, usa los controles de ejecutor y carpeta en la parte superior de la vista. Cuando no haya ningún proyecto seleccionado, elige uno primero.

## Leer un pull request {#read-a-pull-request}

Explora los grupos **Pendientes de mi revisión**, **Pendientes de revisión de mi equipo**, **Creados por mí** y **Otros abiertos**, o busca y pega un enlace de pull request. Selecciona un pull request para leer su **Resumen**, **Cambios** y **Checks**. Los comentarios de revisión existentes aparecen en el diff igual que en GitHub. **Abrir en GitHub** abre el pull request en su alojamiento de GitHub. Elige **Actualizar** para actualizar la lista. Cambiar a otro proyecto o ejecutor cierra el pull request abierto.

## Comprobar el estado de GitHub CLI {#check-github-cli-status}

Abre **Configuración > Servidor > GitHub**. Cada ejecutor muestra si su GitHub CLI está instalada y autenticada, por ejemplo **Conectado como login@host** o **Sin autenticar**. Elige **Actualizar** para comprobarlo de nuevo. Cuando un ejecutor no está autenticado, la tarjeta muestra el comando `gh auth login` que debes ejecutar en ese ejecutor. Esta página solo informa del estado. No tiene configuración ni vincula nada.

## Automatizar revisiones con un flujo de trabajo {#automate-reviews-with-a-workflow}

Garcon no inicia ninguna revisión por sí solo. Para revisar cada pull request nuevo, escribe un [flujo de trabajo](/es/workflows/#watching-for-pull-requests) con un agente normal que pueda llegar a GitHub a través de `gh` o de la API. Pídele que espere, vuelva a comprobar hasta encontrar un pull request nuevo y emita una señal de flujo de trabajo. Añade un agente de revisión por cada señal y un paso de decisión donde quieras tener control. Un paso de Shell es una forma opcional de ejecutar una comprobación.
