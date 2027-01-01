---
title: "Garcon Skills"
description: "Instala el paquete complementario de skills y elige flujos de trabajo para coordinación, mensajes, delegación, programaciones, tickets y revisión especializada."
---

Garcon Skills es el paquete complementario opcional que enseña a los agentes compatibles a usar las interfaces de control visibles de Garcon. Es independiente de la aplicación Garcon y no crea permisos nuevos para los workers.

## Instalar {#install}

En la cuenta o el equipo donde el agente carga sus skills:

```sh
git clone https://github.com/cfal/garcon-skills.git
cd garcon-skills
./link.sh
```

El instalador enlaza las skills en `~/.claude/skills`, `~/.codex/skills`, `~/.agents/skills` y `~/.pi/agent/skills`. Reemplaza las entradas existentes con los mismos nombres, incluidas las entradas que no son enlaces simbólicos. Haz primero una copia de seguridad de tus personalizaciones locales. Mantén el checkout disponible porque las entradas instaladas son enlaces.

Ejecuta `./unlink.sh` desde el checkout para eliminar únicamente los enlaces simbólicos que apunten de vuelta a él. Instalar en el controlador no instala las skills en los ejecutores remotos; repite la instalación donde se ejecutan realmente los agentes.

Garcon incluye scripts para Captain, los especialistas de Amp, agentes independientes, tareas delegadas, mensajes, programaciones, tickets, equipos gestionados y flujos de trabajo. Para trabajo dentro de un chat de Garcon, prefiere seleccionar el [prompt o script](/es/prompts-and-scripts/) correspondiente; no necesita la instalación de la skill complementaria. Usa este paquete para flujos de trabajo basados en la CLI y para skills que Garcon aún no incluye como prompts y scripts.

## Elegir un flujo de trabajo {#choose-a-workflow}

| Skill | Propósito |
| --- | --- |
| `garcon-captain` | Buscar, inspeccionar, organizar y coordinar chats visibles |
| `garcon-agent` | Iniciar o reanudar un agente seleccionado de Pi, Claude, Codex u OpenCode mediante la CLI |
| `garcon-task` | Gestionar chats hijos delegados directos mediante comandos dentro del chat |
| `garcon-message` | Enviar mensajes a chats existentes, con procedencia visible salvo que se solicite explícitamente de forma anónima |
| `garcon-schedule` | Programar un prompt futuro o recurrente en el chat actual |
| `garcon-ticket` | Leer, crear, reclamar, actualizar y cerrar tickets duraderos |
| `garcon-amp` | Equipar a un chat principal con especialistas Oracle, Finder, Librarian y Reporter nuevos |

Pide un flujo de trabajo acotado: “Usa Garcon para pedir una revisión independiente de este diff” es más útil que una instrucción vaga de crear ayudantes. Especifica el directorio, el resultado deseado, las restricciones de edición y las expectativas de validación.

## Requisitos y autoridad {#requirements-and-authority}

Comprueba las [reglas de Script y los permisos de CLI de los ejecutores](/es/permissions/) para las operaciones que usa la skill. Un lanzador de CLI remoto necesita una cuenta de worker autorizada y un entorno de ejecución detectable.

Las skills usan valores exactos del catálogo en vivo y devuelven chats, mensajes o resultados visibles. No conceden el modo “Omitir permisos”, no sincronizan archivos ni garantizan un trabajo correcto. Inspecciona cada resultado y el diff real.

## Skills frente a prompts y scripts {#skills-versus-prompts-and-scripts}

Los [prompts y scripts](/es/prompts-and-scripts/) pueden aportar instrucciones o funciones de Python para un chat. Una skill también puede requerir archivos locales o lanzadores en el ejecutor.

Comprueba la skill instalada con los controles actuales de [comandos de agentes](/es/agent-commands/) antes de usar ejemplos antiguos de XML.
