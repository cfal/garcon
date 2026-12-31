---
title: "Fragmentos y variables"
description: "Guarda prompts reutilizables, expande variables de argumentos y de tiempo, y usa los mismos fragmentos en chats y trabajo programado."
---

Los fragmentos insertan texto reutilizable y editable en un prompt. Se diferencian de los preámbulos: la inserción cambia el borrador que puedes inspeccionar, en lugar de aplicar instrucciones en un momento concreto de la conversación.

## Guardar e insertar {#save-and-insert}

Abre **Fragmentos** desde Más acciones. Elige un alias, una plantilla y argumentos predeterminados opcionales. Inserta con el selector, el disparador en línea (por defecto `;;`), o `/snippet <alias> [arguments]` (`/s` es la forma corta del comando). El alias es obligatorio para los fragmentos. Los preámbulos y scripts con nombre también aparecen en el selector compartido.

En el chat, `/s amp` (en cualquier mayúscula, como `/s AMP`) coincide con el alias exacto `amp`, y `;;` abre el selector compartido. `/s` solo busca el alias asignado, nunca un título ni el prefijo `garcon-`; si ningún alias coincide, el selector se abre con lo escrito como búsqueda. En el selector, scripts y fragmentos se ordenan juntos por nombre. Los scripts conservan su icono y color de script y muestran su alias (o su título completo si no tienen) como título de fila, con el título y la descripción debajo en una línea (solo la descripción sin alias). La búsqueda del selector también encuentra títulos y descripciones. Las etiquetas muestran siempre el título completo; los fragmentos y preámbulos de texto insertan texto editable. Los prompts programados y Shell no ofrecen scripts.

Por ejemplo, guarda una plantilla de revisión:

```text
Review {{arguments}} in {{project_path}}.
Prioritize correctness, failure cases and missing tests.
Do not change files. Report findings with file references.
```

Proporciona los argumentos mediante el selector e inspecciona el borrador expandido antes de enviarlo. La inserción por sí sola no inicia un agente ni valida un comando de shell.

## Variables de plantilla {#template-variables}

| Variable | Significado |
| --- | --- |
| `{{arguments}}` | Argumentos proporcionados o valores predeterminados guardados |
| `{{project_path}}` | Ruta autoritativa del proyecto de destino |
| `{{chat_id}}` | Identidad del chat de destino |
| `{{current_date}}` | Fecha UTC, `YYYY-MM-DD` |
| `{{current_date_local}}` | Fecha local del controlador, `YYYY-MM-DD` |

La inserción ordinaria resuelve las fechas de inmediato. El texto que parece una variable de plantilla dentro de valores de argumentos o rutas permanece literal en lugar de interpretarse de forma recursiva. `{{current_time}}` no se admite.

## Prompts programados {#scheduled-prompts}

El editor de prompts programados admite Insertar fragmento y el disparador en línea. Los argumentos y la ruta del proyecto de destino se expanden durante la inserción; los tokens de ID de chat y de fecha permanecen activos hasta cada envío. El cuerpo y el título de chat personalizado usan el mismo instante de envío.

Guardar almacena el texto editable expandido, no una referencia en vivo. Las ediciones posteriores de fragmentos no reescriben las programaciones existentes. Para diferir las fechas correctamente, inserta a través del editor de programación en lugar de expandir primero un borrador ordinario.

## Shell y Notes {#shell-and-notes}

La interpretación automática de comandos con barra y fragmentos está desactivada para la entrada literal de Shell, pero la inserción explícita sigue disponible como acción de redacción. Inspecciona cada comando insertado antes de enviarlo. El sistema de fragmentos no escapa los caracteres especiales del shell ni valida la seguridad del comando.

Las plantillas y los argumentos están limitados cada uno a 32 000 caracteres; los fragmentos expandidos están limitados a 64 000. Cambia el disparador en línea en **Configuración > Aplicación > Comportamiento** si entra en conflicto con tu texto habitual.
