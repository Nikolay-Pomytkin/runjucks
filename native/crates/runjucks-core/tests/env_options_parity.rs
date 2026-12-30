//! Nunjucks 3.2.4 parity for Environment options: trimBlocks, lstripBlocks, throwOnUndefined,
//! custom tags (including raw/verbatim blocks), checked against live Nunjucks output.
use runjucks_core::lexer::Tags;
use runjucks_core::Environment;
use serde_json::{json, Value};

struct Case {
    src: &'static str,
    setup: fn(&mut Environment),
    ctx: fn() -> Value,
    /// None means Nunjucks throws.
    expect: Option<&'static str>,
}

const CASES: &[Case] = &[
    Case {
        src: "a\n  {% if true %}\n  b\n  {% endif %}\nc",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\n  \n  b\n  \nc"),
    },
    Case {
        src: "a\n\t  {% if true %}\n\tb\n\t{% endif %}\nc",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\n\t  \n\tb\n\t\nc"),
    },
    Case {
        src: "a\r\n  {% if true %}\r\n  b\r\n  {% endif %}\r\nc",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\r\n  \r\n  b\r\n  \r\nc"),
    },
    Case {
        src: "{% if true %}{% if true %}x{% endif %}{% endif %}\n",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("x\n"),
    },
    Case {
        src: "  {# comment #}\n  x\n",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("  \n  x\n"),
    },
    Case {
        src: "a\n   {# c #}\n",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\n   \n"),
    },
    Case {
        src: "{% raw %}\n  {% if x %}\n{% endraw %}\n  {% if true %}\ny{% endif %}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\n  {% if x %}\n\n  \ny"),
    },
    Case {
        src: "  {% raw %}  {% endraw %}\n",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("    \n"),
    },
    Case {
        src: "  {%- if true -%}\n  x\n  {%- endif -%}\n",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("x"),
    },
    Case {
        src: "  {%+ if true +%}\n  x\n  {%+ endif +%}\n",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "{{ x }} {% if true %}y{% endif %}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X y"),
    },
    Case {
        src: "{{ x }}  {% if true %}{% endif %}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X  "),
    },
    Case {
        src: "{# c #} {% if true %}y{% endif %}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" y"),
    },
    Case {
        src: "{{ x }}\n {% if true %}y{% endif %}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X\n y"),
    },
    Case {
        src: "a\n  {% if true %}\n",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "a\n {% if true %}\nb",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "a\r  {% if true %}\rb",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: " \t {% if true %} \t\n x",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "{% if true %}\r\n",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "\n  {% if true %}\n",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "a\n  {% for i in [1,2] %}\n  {{ i }}\n  {% endfor %}\nb",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\n  \n  1\n  \n  2\n  \nb"),
    },
    Case {
        src: "{% raw -%}\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\nxy"),
    },
    Case {
        src: "{%- raw -%}\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\nxy"),
    },
    Case {
        src: "{% verbatim -%}\nx{% endverbatim %}\ny",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\nxy"),
    },
    Case {
        src: "{% raw %}abc",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("abc"),
    },
    Case {
        src: "{% raw %}{{ x }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X"),
    },
    Case {
        src: "{% raw %}{% raw %}a{% endraw %}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("{% raw %}a{% endraw %}"),
    },
    Case {
        src: "{% raw %}a{% endraw x %}b{% endraw %}c",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a{% endraw x %}bc"),
    },
    Case {
        src: "{% raw %}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(""),
    },
    Case {
        src: "a\n  {% if true %}\n  b\n  {% endif %}\nc",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\n    b\n  c"),
    },
    Case {
        src: "a\n\t  {% if true %}\n\tb\n\t{% endif %}\nc",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\n\t  \tb\n\tc"),
    },
    Case {
        src: "a\r\n  {% if true %}\r\n  b\r\n  {% endif %}\r\nc",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\r\n    b\r\n  c"),
    },
    Case {
        src: "{% if true %}{% if true %}x{% endif %}{% endif %}\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("x"),
    },
    Case {
        src: "  {# comment #}\n  x\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("  \n  x\n"),
    },
    Case {
        src: "a\n   {# c #}\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\n   \n"),
    },
    Case {
        src: "{% raw %}\n  {% if x %}\n{% endraw %}\n  {% if true %}\ny{% endif %}",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("  {% if x %}\n\n  y"),
    },
    Case {
        src: "  {% raw %}  {% endraw %}\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("    \n"),
    },
    Case {
        src: "  {%- if true -%}\n  x\n  {%- endif -%}\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("x"),
    },
    Case {
        src: "  {%+ if true +%}\n  x\n  {%+ endif +%}\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "{{ x }} {% if true %}y{% endif %}",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X y"),
    },
    Case {
        src: "{{ x }}  {% if true %}{% endif %}",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X  "),
    },
    Case {
        src: "{# c #} {% if true %}y{% endif %}",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" y"),
    },
    Case {
        src: "{{ x }}\n {% if true %}y{% endif %}",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X\n y"),
    },
    Case {
        src: "a\n  {% if true %}\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "a\n {% if true %}\nb",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "a\r  {% if true %}\rb",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: " \t {% if true %} \t\n x",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "{% if true %}\r\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "\n  {% if true %}\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "a\n  {% for i in [1,2] %}\n  {{ i }}\n  {% endfor %}\nb",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\n    1\n    2\n  b"),
    },
    Case {
        src: "{% raw -%}\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("xy"),
    },
    Case {
        src: "{%- raw -%}\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("xy"),
    },
    Case {
        src: "{% verbatim -%}\nx{% endverbatim %}\ny",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("xy"),
    },
    Case {
        src: "{% raw %}abc",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("abc"),
    },
    Case {
        src: "{% raw %}{{ x }}",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X"),
    },
    Case {
        src: "{% raw %}{% raw %}a{% endraw %}",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("{% raw %}a{% endraw %}"),
    },
    Case {
        src: "{% raw %}a{% endraw x %}b{% endraw %}c",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a{% endraw x %}bc"),
    },
    Case {
        src: "{% raw %}",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(""),
    },
    Case {
        src: "a\n  {% if true %}\n  b\n  {% endif %}\nc",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\n\n  b\n\nc"),
    },
    Case {
        src: "a\n\t  {% if true %}\n\tb\n\t{% endif %}\nc",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\n\n\tb\n\nc"),
    },
    Case {
        src: "a\r\n  {% if true %}\r\n  b\r\n  {% endif %}\r\nc",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\r\n\r\n  b\r\n\r\nc"),
    },
    Case {
        src: "{% if true %}{% if true %}x{% endif %}{% endif %}\n",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("x\n"),
    },
    Case {
        src: "  {# comment #}\n  x\n",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("  \n  x\n"),
    },
    Case {
        src: "a\n   {# c #}\n",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\n   \n"),
    },
    Case {
        src: "{% raw %}\n  {% if x %}\n{% endraw %}\n  {% if true %}\ny{% endif %}",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\n  {% if x %}\n\n\ny"),
    },
    Case {
        src: "  {% raw %}  {% endraw %}\n",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("  \n"),
    },
    Case {
        src: "  {%- if true -%}\n  x\n  {%- endif -%}\n",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("x"),
    },
    Case {
        src: "  {%+ if true +%}\n  x\n  {%+ endif +%}\n",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "{{ x }} {% if true %}y{% endif %}",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X y"),
    },
    Case {
        src: "{{ x }}  {% if true %}{% endif %}",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X  "),
    },
    Case {
        src: "{# c #} {% if true %}y{% endif %}",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" y"),
    },
    Case {
        src: "{{ x }}\n {% if true %}y{% endif %}",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X\ny"),
    },
    Case {
        src: "a\n  {% if true %}\n",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "a\n {% if true %}\nb",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "a\r  {% if true %}\rb",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: " \t {% if true %} \t\n x",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "{% if true %}\r\n",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "\n  {% if true %}\n",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "a\n  {% for i in [1,2] %}\n  {{ i }}\n  {% endfor %}\nb",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\n\n  1\n\n  2\n\nb"),
    },
    Case {
        src: "{% raw -%}\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\nxy"),
    },
    Case {
        src: "{%- raw -%}\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\nxy"),
    },
    Case {
        src: "{% verbatim -%}\nx{% endverbatim %}\ny",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\nxy"),
    },
    Case {
        src: "{% raw %}abc",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("abc"),
    },
    Case {
        src: "{% raw %}{{ x }}",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X"),
    },
    Case {
        src: "{% raw %}{% raw %}a{% endraw %}",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("{% raw %}a{% endraw %}"),
    },
    Case {
        src: "{% raw %}a{% endraw x %}b{% endraw %}c",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a{% endraw x %}bc"),
    },
    Case {
        src: "{% raw %}",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(""),
    },
    Case {
        src: "a\n  {% if true %}\n  b\n  {% endif %}\nc",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\n  b\nc"),
    },
    Case {
        src: "a\n\t  {% if true %}\n\tb\n\t{% endif %}\nc",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\n\tb\nc"),
    },
    Case {
        src: "a\r\n  {% if true %}\r\n  b\r\n  {% endif %}\r\nc",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\r\n  b\r\nc"),
    },
    Case {
        src: "{% if true %}{% if true %}x{% endif %}{% endif %}\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("x"),
    },
    Case {
        src: "  {# comment #}\n  x\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("  \n  x\n"),
    },
    Case {
        src: "a\n   {# c #}\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\n   \n"),
    },
    Case {
        src: "{% raw %}\n  {% if x %}\n{% endraw %}\n  {% if true %}\ny{% endif %}",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("  {% if x %}\n\ny"),
    },
    Case {
        src: "  {% raw %}  {% endraw %}\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("  \n"),
    },
    Case {
        src: "  {%- if true -%}\n  x\n  {%- endif -%}\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("x"),
    },
    Case {
        src: "  {%+ if true +%}\n  x\n  {%+ endif +%}\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "{{ x }} {% if true %}y{% endif %}",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X y"),
    },
    Case {
        src: "{{ x }}  {% if true %}{% endif %}",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X  "),
    },
    Case {
        src: "{# c #} {% if true %}y{% endif %}",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" y"),
    },
    Case {
        src: "{{ x }}\n {% if true %}y{% endif %}",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X\ny"),
    },
    Case {
        src: "a\n  {% if true %}\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "a\n {% if true %}\nb",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "a\r  {% if true %}\rb",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: " \t {% if true %} \t\n x",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "{% if true %}\r\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "\n  {% if true %}\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "a\n  {% for i in [1,2] %}\n  {{ i }}\n  {% endfor %}\nb",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\n  1\n  2\nb"),
    },
    Case {
        src: "{% raw -%}\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("xy"),
    },
    Case {
        src: "{%- raw -%}\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("xy"),
    },
    Case {
        src: "{% verbatim -%}\nx{% endverbatim %}\ny",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("xy"),
    },
    Case {
        src: "{% raw %}abc",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("abc"),
    },
    Case {
        src: "{% raw %}{{ x }}",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X"),
    },
    Case {
        src: "{% raw %}{% raw %}a{% endraw %}",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("{% raw %}a{% endraw %}"),
    },
    Case {
        src: "{% raw %}a{% endraw x %}b{% endraw %}c",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a{% endraw x %}bc"),
    },
    Case {
        src: "{% raw %}",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(""),
    },
    Case {
        src: "<% raw %>{{ x }}<% endraw %>",
        setup: |env| {
            let _ = &env;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "[% raw %]{{ x }}[% endraw %]",
        setup: |env| {
            let _ = &env;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "<% raw %>a{% endraw %}b",
        setup: |env| {
            let _ = &env;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("ab"),
    },
    Case {
        src: "[% raw %]a{% endraw %}b",
        setup: |env| {
            let _ = &env;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("ab"),
    },
    Case {
        src: "<% raw %>a{% endraw %}<% if true %>y<% endif %>",
        setup: |env| {
            let _ = &env;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("ay"),
    },
    Case {
        src: "[% raw %]a{% endraw %}[% if true %]y[% endif %]",
        setup: |env| {
            let _ = &env;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("ay"),
    },
    Case {
        src: "<% raw %>\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\nx\ny"),
    },
    Case {
        src: "[% raw %]\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\nx\ny"),
    },
    Case {
        src: "<%- raw -%>\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\nxy"),
    },
    Case {
        src: "[%- raw -%]\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\nxy"),
    },
    Case {
        src: "[% raw %]{% if %}{{ x }}[% endraw %]",
        setup: |env| {
            let _ = &env;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("[% raw %]{% if %}X[% endraw %]"),
    },
    Case {
        src: "[% raw %]{% if %}{{ x }}[% endraw %]",
        setup: |env| {
            let _ = &env;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "<% raw %>a{% raw %}b{% endraw %}c{% endraw %}d",
        setup: |env| {
            let _ = &env;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a{% raw %}b{% endraw %}cd"),
    },
    Case {
        src: "[% raw %]a{% raw %}b{% endraw %}c{% endraw %}d",
        setup: |env| {
            let _ = &env;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a{% raw %}b{% endraw %}cd"),
    },
    Case {
        src: "<% raw %>{{ x }}<% endraw %>",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "[% raw %]{{ x }}[% endraw %]",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "<% raw %>a{% endraw %}b",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("ab"),
    },
    Case {
        src: "[% raw %]a{% endraw %}b",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("ab"),
    },
    Case {
        src: "<% raw %>a{% endraw %}<% if true %>y<% endif %>",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("ay"),
    },
    Case {
        src: "[% raw %]a{% endraw %}[% if true %]y[% endif %]",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("ay"),
    },
    Case {
        src: "<% raw %>\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("x\ny"),
    },
    Case {
        src: "[% raw %]\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("x\ny"),
    },
    Case {
        src: "<%- raw -%>\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("xy"),
    },
    Case {
        src: "[%- raw -%]\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("xy"),
    },
    Case {
        src: "[% raw %]{% if %}{{ x }}[% endraw %]",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("[% raw %]{% if %}X[% endraw %]"),
    },
    Case {
        src: "[% raw %]{% if %}{{ x }}[% endraw %]",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "<% raw %>a{% raw %}b{% endraw %}c{% endraw %}d",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a{% raw %}b{% endraw %}cd"),
    },
    Case {
        src: "[% raw %]a{% raw %}b{% endraw %}c{% endraw %}d",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a{% raw %}b{% endraw %}cd"),
    },
    Case {
        src: "<% raw %>{{ x }}<% endraw %>",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "[% raw %]{{ x }}[% endraw %]",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "<% raw %>a{% endraw %}b",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("ab"),
    },
    Case {
        src: "[% raw %]a{% endraw %}b",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("ab"),
    },
    Case {
        src: "<% raw %>a{% endraw %}<% if true %>y<% endif %>",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("ay"),
    },
    Case {
        src: "[% raw %]a{% endraw %}[% if true %]y[% endif %]",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("ay"),
    },
    Case {
        src: "<% raw %>\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\nx\ny"),
    },
    Case {
        src: "[% raw %]\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\nx\ny"),
    },
    Case {
        src: "<%- raw -%>\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\nxy"),
    },
    Case {
        src: "[%- raw -%]\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\nxy"),
    },
    Case {
        src: "[% raw %]{% if %}{{ x }}[% endraw %]",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("[% raw %]{% if %}X[% endraw %]"),
    },
    Case {
        src: "[% raw %]{% if %}{{ x }}[% endraw %]",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "<% raw %>a{% raw %}b{% endraw %}c{% endraw %}d",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a{% raw %}b{% endraw %}cd"),
    },
    Case {
        src: "[% raw %]a{% raw %}b{% endraw %}c{% endraw %}d",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a{% raw %}b{% endraw %}cd"),
    },
    Case {
        src: "<% raw %>{{ x }}<% endraw %>",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "[% raw %]{{ x }}[% endraw %]",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "<% raw %>a{% endraw %}b",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("ab"),
    },
    Case {
        src: "[% raw %]a{% endraw %}b",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("ab"),
    },
    Case {
        src: "<% raw %>a{% endraw %}<% if true %>y<% endif %>",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("ay"),
    },
    Case {
        src: "[% raw %]a{% endraw %}[% if true %]y[% endif %]",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("ay"),
    },
    Case {
        src: "<% raw %>\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("x\ny"),
    },
    Case {
        src: "[% raw %]\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("x\ny"),
    },
    Case {
        src: "<%- raw -%>\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("xy"),
    },
    Case {
        src: "[%- raw -%]\nx{% endraw %}\ny",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("xy"),
    },
    Case {
        src: "[% raw %]{% if %}{{ x }}[% endraw %]",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("[% raw %]{% if %}X[% endraw %]"),
    },
    Case {
        src: "[% raw %]{% if %}{{ x }}[% endraw %]",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: None,
    },
    Case {
        src: "<% raw %>a{% raw %}b{% endraw %}c{% endraw %}d",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "<%".into(),
                block_end: "%>".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a{% raw %}b{% endraw %}cd"),
    },
    Case {
        src: "[% raw %]a{% raw %}b{% endraw %}c{% endraw %}d",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                block_start: "[%".into(),
                block_end: "%]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a{% raw %}b{% endraw %}cd"),
    },
    Case {
        src: "[[ x ]] {{ x }} {% if true %}y{% endif %}",
        setup: |env| {
            let _ = &env;
            env.tags = Some(Tags {
                variable_start: "[[".into(),
                variable_end: "]]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X {{ x }} y"),
    },
    Case {
        src: "[[- x -]]\n  z",
        setup: |env| {
            let _ = &env;
            env.tags = Some(Tags {
                variable_start: "[[".into(),
                variable_end: "]]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("Xz"),
    },
    Case {
        src: "a \n  [[ x ]]\n",
        setup: |env| {
            let _ = &env;
            env.tags = Some(Tags {
                variable_start: "[[".into(),
                variable_end: "]]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a \n  X\n"),
    },
    Case {
        src: "[[ x | upper ]]",
        setup: |env| {
            let _ = &env;
            env.tags = Some(Tags {
                variable_start: "[[".into(),
                variable_end: "]]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X"),
    },
    Case {
        src: "a[[- x -]]b",
        setup: |env| {
            let _ = &env;
            env.tags = Some(Tags {
                variable_start: "[[".into(),
                variable_end: "]]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("aXb"),
    },
    Case {
        src: "[[ x ]] {{ x }} {% if true %}y{% endif %}",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.tags = Some(Tags {
                variable_start: "[[".into(),
                variable_end: "]]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X {{ x }} y"),
    },
    Case {
        src: "[[- x -]]\n  z",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.tags = Some(Tags {
                variable_start: "[[".into(),
                variable_end: "]]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("Xz"),
    },
    Case {
        src: "a \n  [[ x ]]\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.tags = Some(Tags {
                variable_start: "[[".into(),
                variable_end: "]]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a \n  X\n"),
    },
    Case {
        src: "[[ x | upper ]]",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.tags = Some(Tags {
                variable_start: "[[".into(),
                variable_end: "]]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X"),
    },
    Case {
        src: "a[[- x -]]b",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.tags = Some(Tags {
                variable_start: "[[".into(),
                variable_end: "]]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("aXb"),
    },
    Case {
        src: "[[ x ]] {{ x }} {% if true %}y{% endif %}",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                variable_start: "[[".into(),
                variable_end: "]]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X {{ x }} y"),
    },
    Case {
        src: "[[- x -]]\n  z",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                variable_start: "[[".into(),
                variable_end: "]]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("Xz"),
    },
    Case {
        src: "a \n  [[ x ]]\n",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                variable_start: "[[".into(),
                variable_end: "]]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a \n  X\n"),
    },
    Case {
        src: "[[ x | upper ]]",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                variable_start: "[[".into(),
                variable_end: "]]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X"),
    },
    Case {
        src: "a[[- x -]]b",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                variable_start: "[[".into(),
                variable_end: "]]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("aXb"),
    },
    Case {
        src: "[[ x ]] {{ x }} {% if true %}y{% endif %}",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                variable_start: "[[".into(),
                variable_end: "]]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X {{ x }} y"),
    },
    Case {
        src: "[[- x -]]\n  z",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                variable_start: "[[".into(),
                variable_end: "]]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("Xz"),
    },
    Case {
        src: "a \n  [[ x ]]\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                variable_start: "[[".into(),
                variable_end: "]]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a \n  X\n"),
    },
    Case {
        src: "[[ x | upper ]]",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                variable_start: "[[".into(),
                variable_end: "]]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("X"),
    },
    Case {
        src: "a[[- x -]]b",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                variable_start: "[[".into(),
                variable_end: "]]".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("aXb"),
    },
    Case {
        src: "<!-- c -->{# c #}x",
        setup: |env| {
            let _ = &env;
            env.tags = Some(Tags {
                comment_start: "<!--".into(),
                comment_end: "-->".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("{# c #}x"),
    },
    Case {
        src: "  <!-- c -->\n  x",
        setup: |env| {
            let _ = &env;
            env.tags = Some(Tags {
                comment_start: "<!--".into(),
                comment_end: "-->".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("  \n  x"),
    },
    Case {
        src: "x<!-- c -->\n y",
        setup: |env| {
            let _ = &env;
            env.tags = Some(Tags {
                comment_start: "<!--".into(),
                comment_end: "-->".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("x\n y"),
    },
    Case {
        src: "<!-- c -->{# c #}x",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.tags = Some(Tags {
                comment_start: "<!--".into(),
                comment_end: "-->".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("{# c #}x"),
    },
    Case {
        src: "  <!-- c -->\n  x",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.tags = Some(Tags {
                comment_start: "<!--".into(),
                comment_end: "-->".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("  \n  x"),
    },
    Case {
        src: "x<!-- c -->\n y",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.tags = Some(Tags {
                comment_start: "<!--".into(),
                comment_end: "-->".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("x\n y"),
    },
    Case {
        src: "<!-- c -->{# c #}x",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                comment_start: "<!--".into(),
                comment_end: "-->".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("{# c #}x"),
    },
    Case {
        src: "  <!-- c -->\n  x",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                comment_start: "<!--".into(),
                comment_end: "-->".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("  \n  x"),
    },
    Case {
        src: "x<!-- c -->\n y",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                comment_start: "<!--".into(),
                comment_end: "-->".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("x\n y"),
    },
    Case {
        src: "<!-- c -->{# c #}x",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                comment_start: "<!--".into(),
                comment_end: "-->".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("{# c #}x"),
    },
    Case {
        src: "  <!-- c -->\n  x",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                comment_start: "<!--".into(),
                comment_end: "-->".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("  \n  x"),
    },
    Case {
        src: "x<!-- c -->\n y",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
            env.tags = Some(Tags {
                comment_start: "<!--".into(),
                comment_end: "-->".into(),
                ..Tags::default()
            });
        },
        ctx: || json!({"x": "X"}),
        expect: Some("x\n y"),
    },
    Case {
        src: "{{ missing }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: None,
    },
    Case {
        src: "{{ missing }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(""),
    },
    Case {
        src: "{{ obj.missing }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: None,
    },
    Case {
        src: "{{ obj.missing }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(""),
    },
    Case {
        src: "{{ missing.a }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: None,
    },
    Case {
        src: "{{ missing.a }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(""),
    },
    Case {
        src: "{{ missing[0] }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: None,
    },
    Case {
        src: "{{ missing[0] }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(""),
    },
    Case {
        src: "{{ nul }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: None,
    },
    Case {
        src: "{{ nul }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(""),
    },
    Case {
        src: "{{ nul.a }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: None,
    },
    Case {
        src: "{{ nul.a }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(""),
    },
    Case {
        src: "{{ obj.a }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("1"),
    },
    Case {
        src: "{{ obj.a }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("1"),
    },
    Case {
        src: "{{ arr[5] }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: None,
    },
    Case {
        src: "{{ arr[5] }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(""),
    },
    Case {
        src: "{{ missing | default(\"x\") }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("x"),
    },
    Case {
        src: "{{ missing | default(\"x\") }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("x"),
    },
    Case {
        src: "{{ missing | default(\"x\", true) }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("x"),
    },
    Case {
        src: "{{ missing | default(\"x\", true) }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("x"),
    },
    Case {
        src: "{{ missing | upper }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(""),
    },
    Case {
        src: "{{ missing | upper }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(""),
    },
    Case {
        src: "{{ missing | length }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("0"),
    },
    Case {
        src: "{{ missing | length }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("0"),
    },
    Case {
        src: "{{ missing | dump }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: None,
    },
    Case {
        src: "{{ missing | dump }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(""),
    },
    Case {
        src: "{{ missing | safe }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(""),
    },
    Case {
        src: "{{ missing | safe }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(""),
    },
    Case {
        src: "{{ missing | default(null) }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: None,
    },
    Case {
        src: "{{ missing | default(null) }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(""),
    },
    Case {
        src: "{{ nul | default(\"x\") }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: None,
    },
    Case {
        src: "{{ nul | default(\"x\") }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(""),
    },
    Case {
        src: "{{ [missing] }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(""),
    },
    Case {
        src: "{{ [missing] }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(""),
    },
    Case {
        src: "{{ [missing, 1] | join(\",\") }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(",1"),
    },
    Case {
        src: "{{ [missing, 1] | join(\",\") }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(",1"),
    },
    Case {
        src: "{{ missing ~ \"x\" }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("undefinedx"),
    },
    Case {
        src: "{{ missing ~ \"x\" }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("undefinedx"),
    },
    Case {
        src: "{{ missing + 1 }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("NaN"),
    },
    Case {
        src: "{{ missing + 1 }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("NaN"),
    },
    Case {
        src: "{{ missing or \"d\" }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("d"),
    },
    Case {
        src: "{{ missing or \"d\" }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("d"),
    },
    Case {
        src: "{{ not missing }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("true"),
    },
    Case {
        src: "{{ not missing }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("true"),
    },
    Case {
        src: "{% if missing %}y{% else %}n{% endif %}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("n"),
    },
    Case {
        src: "{% if missing %}y{% else %}n{% endif %}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("n"),
    },
    Case {
        src: "{% for i in missing %}{{ i }}{% else %}none{% endfor %}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("none"),
    },
    Case {
        src: "{% for i in missing %}{{ i }}{% else %}none{% endfor %}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("none"),
    },
    Case {
        src: "{{ missing is defined }} {{ missing is undefined }} {{ nul is defined }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("false true true"),
    },
    Case {
        src: "{{ missing is defined }} {{ missing is undefined }} {{ nul is defined }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("false true true"),
    },
    Case {
        src: "{% set x = missing %}{% if x is undefined %}u{% endif %}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("u"),
    },
    Case {
        src: "{% set x = missing %}{% if x is undefined %}u{% endif %}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("u"),
    },
    Case {
        src: "{% set x = null %}{{ x }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: None,
    },
    Case {
        src: "{% set x = null %}{{ x }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(""),
    },
    Case {
        src: "{% macro m(a) %}[{{ a }}]{% endmacro %}{{ m() }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: None,
    },
    Case {
        src: "{% macro m(a) %}[{{ a }}]{% endmacro %}{{ m() }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("[]"),
    },
    Case {
        src: "{% macro m(a) %}[{{ a | default(\"z\") }}]{% endmacro %}{{ m(missing) }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("[z]"),
    },
    Case {
        src: "{% macro m(a) %}[{{ a | default(\"z\") }}]{% endmacro %}{{ m(missing) }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("[z]"),
    },
    Case {
        src: "{% for i in [1] %}{{ loop.foo }}{% endfor %}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: None,
    },
    Case {
        src: "{% for i in [1] %}{{ loop.foo }}{% endfor %}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(""),
    },
    Case {
        src: "{% for i in [1] %}{{ loop.index }}{% endfor %}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("1"),
    },
    Case {
        src: "{% for i in [1] %}{{ loop.index }}{% endfor %}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some("1"),
    },
    Case {
        src: "{% filter upper %}{{ missing }}{% endfilter %}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: None,
    },
    Case {
        src: "{% filter upper %}{{ missing }}{% endfilter %}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(""),
    },
    Case {
        src: "{{ missing if true }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: None,
    },
    Case {
        src: "{{ missing if true }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(""),
    },
    Case {
        src: "{{ (missing) }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: None,
    },
    Case {
        src: "{{ (missing) }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(""),
    },
    Case {
        src: "{{ missing | first }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: None,
    },
    Case {
        src: "{{ missing | first }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: None,
    },
    Case {
        src: "{{ range(missing) }}",
        setup: |env| {
            let _ = &env;
            env.throw_on_undefined = true;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(""),
    },
    Case {
        src: "{{ range(missing) }}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"obj": {"a": 1}, "nul": null, "arr": [1], "n": 0, "s": "", "f": false}),
        expect: Some(""),
    },
    Case {
        src: "{% raw -%} x {% endraw %}{# c #}\n",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x \n"),
    },
    Case {
        src: "{% raw -%} x {% endraw %}{{ 1 }}\n",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x 1\n"),
    },
    Case {
        src: "{% raw -%} x {% endraw %}{% if true %}\ny{% endif %}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x \ny"),
    },
    Case {
        src: "{% raw %}\nabc",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\nabc"),
    },
    Case {
        src: "{% verbatim %}\nabc",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\nabc"),
    },
    Case {
        src: "a{% raw %}\nabc",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\nabc"),
    },
    Case {
        src: "{% raw %}\n",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\n"),
    },
    Case {
        src: "{% raw -%}\nabc",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("abc"),
    },
    Case {
        src: "{% raw -%} x {% endraw %}{# c #} \n",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x  \n"),
    },
    Case {
        src: "{% raw -%}{% endraw %}{# c #}\n",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\n"),
    },
    Case {
        src: "{% verbatim -%} x {% endverbatim %}{# c #}\n",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x \n"),
    },
    Case {
        src: "{% raw -%} x {% endraw %}  {{ 1 }}\n",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x 1\n"),
    },
    Case {
        src: "{% verbatim %}\nabc",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\nabc"),
    },
    Case {
        src: "a{% verbatim %}\r\nabc",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\r\nabc"),
    },
    Case {
        src: "{% raw -%} x {% endraw %}{# c #}\n",
        setup: |env| {
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x \n"),
    },
    Case {
        src: "{% raw -%} x {% endraw %}{{ 1 }}\n",
        setup: |env| {
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x 1\n"),
    },
    Case {
        src: "{% raw -%} x {% endraw %}{% if true %}\ny{% endif %}",
        setup: |env| {
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x y"),
    },
    Case {
        src: "{% raw %}\nabc",
        setup: |env| {
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("abc"),
    },
    Case {
        src: "{% verbatim %}\nabc",
        setup: |env| {
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("abc"),
    },
    Case {
        src: "a{% raw %}\nabc",
        setup: |env| {
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("aabc"),
    },
    Case {
        src: "{% raw %}\n",
        setup: |env| {
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(""),
    },
    Case {
        src: "{% raw -%}\nabc",
        setup: |env| {
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("abc"),
    },
    Case {
        src: "{% raw -%} x {% endraw %}{# c #} \n",
        setup: |env| {
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x  \n"),
    },
    Case {
        src: "{% raw -%}{% endraw %}{# c #}\n",
        setup: |env| {
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\n"),
    },
    Case {
        src: "{% verbatim -%} x {% endverbatim %}{# c #}\n",
        setup: |env| {
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x \n"),
    },
    Case {
        src: "{% raw -%} x {% endraw %}  {{ 1 }}\n",
        setup: |env| {
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x 1\n"),
    },
    Case {
        src: "{% verbatim %}\nabc",
        setup: |env| {
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("abc"),
    },
    Case {
        src: "a{% verbatim %}\r\nabc",
        setup: |env| {
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("aabc"),
    },
    Case {
        src: "{% raw -%} x {% endraw %}{# c #}\n",
        setup: |env| {
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x \n"),
    },
    Case {
        src: "{% raw -%} x {% endraw %}{{ 1 }}\n",
        setup: |env| {
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x 1\n"),
    },
    Case {
        src: "{% raw -%} x {% endraw %}{% if true %}\ny{% endif %}",
        setup: |env| {
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x \ny"),
    },
    Case {
        src: "{% raw %}\nabc",
        setup: |env| {
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\nabc"),
    },
    Case {
        src: "{% verbatim %}\nabc",
        setup: |env| {
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\nabc"),
    },
    Case {
        src: "a{% raw %}\nabc",
        setup: |env| {
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\nabc"),
    },
    Case {
        src: "{% raw %}\n",
        setup: |env| {
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\n"),
    },
    Case {
        src: "{% raw -%}\nabc",
        setup: |env| {
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("abc"),
    },
    Case {
        src: "{% raw -%} x {% endraw %}{# c #} \n",
        setup: |env| {
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x  \n"),
    },
    Case {
        src: "{% raw -%}{% endraw %}{# c #}\n",
        setup: |env| {
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\n"),
    },
    Case {
        src: "{% verbatim -%} x {% endverbatim %}{# c #}\n",
        setup: |env| {
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x \n"),
    },
    Case {
        src: "{% raw -%} x {% endraw %}  {{ 1 }}\n",
        setup: |env| {
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x 1\n"),
    },
    Case {
        src: "{% verbatim %}\nabc",
        setup: |env| {
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\nabc"),
    },
    Case {
        src: "a{% verbatim %}\r\nabc",
        setup: |env| {
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a\r\nabc"),
    },
    Case {
        src: "{% raw -%} x {% endraw %}{# c #}\n",
        setup: |env| {
            env.trim_blocks = true; env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x \n"),
    },
    Case {
        src: "{% raw -%} x {% endraw %}{{ 1 }}\n",
        setup: |env| {
            env.trim_blocks = true; env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x 1\n"),
    },
    Case {
        src: "{% raw -%} x {% endraw %}{% if true %}\ny{% endif %}",
        setup: |env| {
            env.trim_blocks = true; env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x y"),
    },
    Case {
        src: "{% raw %}\nabc",
        setup: |env| {
            env.trim_blocks = true; env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("abc"),
    },
    Case {
        src: "{% verbatim %}\nabc",
        setup: |env| {
            env.trim_blocks = true; env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("abc"),
    },
    Case {
        src: "a{% raw %}\nabc",
        setup: |env| {
            env.trim_blocks = true; env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("aabc"),
    },
    Case {
        src: "{% raw %}\n",
        setup: |env| {
            env.trim_blocks = true; env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(""),
    },
    Case {
        src: "{% raw -%}\nabc",
        setup: |env| {
            env.trim_blocks = true; env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("abc"),
    },
    Case {
        src: "{% raw -%} x {% endraw %}{# c #} \n",
        setup: |env| {
            env.trim_blocks = true; env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x  \n"),
    },
    Case {
        src: "{% raw -%}{% endraw %}{# c #}\n",
        setup: |env| {
            env.trim_blocks = true; env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\n"),
    },
    Case {
        src: "{% verbatim -%} x {% endverbatim %}{# c #}\n",
        setup: |env| {
            env.trim_blocks = true; env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x \n"),
    },
    Case {
        src: "{% raw -%} x {% endraw %}  {{ 1 }}\n",
        setup: |env| {
            env.trim_blocks = true; env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some(" x 1\n"),
    },
    Case {
        src: "{% verbatim %}\nabc",
        setup: |env| {
            env.trim_blocks = true; env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("abc"),
    },
    Case {
        src: "a{% verbatim %}\r\nabc",
        setup: |env| {
            env.trim_blocks = true; env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("aabc"),
    },
    Case {
        src: "{% if true -%}{% raw %}x{% endraw %}  y{% endif %}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("x  y"),
    },
    Case {
        src: "{% if true -%}{% verbatim %}x{% endverbatim %}  y{% endif %}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("x  y"),
    },
    Case {
        src: "a{{- \"\" -}}{% raw %}x{% endraw %}\n  y",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("ax\n  y"),
    },
    Case {
        src: "{% if true -%}{% raw -%}x{% endraw %}  y{% endif %}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("xy"),
    },
    Case {
        src: "{% if true -%}{% raw %}  x{% endraw %}y{% endif %}",
        setup: |env| {
            let _ = &env;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("  xy"),
    },
    Case {
        src: "{% if true -%}{% raw %}x{% endraw %}  y{% endif %}",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("x  y"),
    },
    Case {
        src: "{% if true -%}{% verbatim %}x{% endverbatim %}  y{% endif %}",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("x  y"),
    },
    Case {
        src: "a{{- \"\" -}}{% raw %}x{% endraw %}\n  y",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("ax\n  y"),
    },
    Case {
        src: "{% if true -%}{% raw -%}x{% endraw %}  y{% endif %}",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("xy"),
    },
    Case {
        src: "{% if true -%}{% raw %}  x{% endraw %}y{% endif %}",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("  xy"),
    },
    Case {
        src: "{% if true -%}{% raw %}x{% endraw %}  y{% endif %}",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("x  y"),
    },
    Case {
        src: "{% if true -%}{% verbatim %}x{% endverbatim %}  y{% endif %}",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("x  y"),
    },
    Case {
        src: "a{{- \"\" -}}{% raw %}x{% endraw %}\n  y",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("ax\n  y"),
    },
    Case {
        src: "{% if true -%}{% raw -%}x{% endraw %}  y{% endif %}",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("xy"),
    },
    Case {
        src: "{% if true -%}{% raw %}  x{% endraw %}y{% endif %}",
        setup: |env| {
            let _ = &env;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("  xy"),
    },
    Case {
        src: "{% raw %}{{ 1 }}\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("1\n"),
    },
    Case {
        src: "{% raw %}{# c #}\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\n"),
    },
    Case {
        src: "{% verbatim %}{{ 1 }}\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("1\n"),
    },
    Case {
        src: "a{% raw %}{{ 1 }}\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a1\n"),
    },
    Case {
        src: "{% raw %}\r\nabc",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("abc"),
    },
    Case {
        src: "{% verbatim %}\r\nabc",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("abc"),
    },
    Case {
        src: "{% raw %}{{ 1 }}\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("1\n"),
    },
    Case {
        src: "{% raw %}{# c #}\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("\n"),
    },
    Case {
        src: "{% verbatim %}{{ 1 }}\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("1\n"),
    },
    Case {
        src: "a{% raw %}{{ 1 }}\n",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("a1\n"),
    },
    Case {
        src: "{% raw %}\r\nabc",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("abc"),
    },
    Case {
        src: "{% verbatim %}\r\nabc",
        setup: |env| {
            let _ = &env;
            env.trim_blocks = true;
            env.lstrip_blocks = true;
        },
        ctx: || json!({"x": "X"}),
        expect: Some("abc"),
    },
];

#[test]
fn env_options_match_nunjucks_sync() {
    let mut failures = Vec::new();
    for (i, c) in CASES.iter().enumerate() {
        let mut env = Environment::default();
        (c.setup)(&mut env);
        let got = env.render_string(c.src.to_string(), (c.ctx)());
        match (c.expect, got) {
            (Some(want), Ok(out)) if out == want => {}
            (None, Err(_)) => {}
            (want, got) => failures.push(format!(
                "case {i} {:?}: expected {want:?}, got {:?}",
                c.src,
                got.as_ref().map_err(|e| e.to_string())
            )),
        }
    }
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[cfg(feature = "async")]
#[tokio::test]
async fn env_options_match_nunjucks_async() {
    let mut failures = Vec::new();
    for (i, c) in CASES.iter().enumerate() {
        let mut env = Environment::default();
        (c.setup)(&mut env);
        let got = env.render_string_async(c.src.to_string(), (c.ctx)()).await;
        match (c.expect, got) {
            (Some(want), Ok(out)) if out == want => {}
            (None, Err(_)) => {}
            (want, got) => failures.push(format!(
                "case {i} {:?}: expected {want:?}, got {:?}",
                c.src,
                got.as_ref().map_err(|e| e.to_string())
            )),
        }
    }
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
