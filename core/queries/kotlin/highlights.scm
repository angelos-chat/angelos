; Kotlin highlights for tree-sitter-kotlin-ng 1.1, which ships no query. Written for Hermes Native
; (MIT) against the grammar's node-types.json and grammar.js. tree-sitter-highlight lets the last
; matching pattern win, so the general patterns come first.
;
; The grammar has no tokens for `true`, `false`, `null`, `break` or `continue`: they parse as
; identifiers, so they are matched by name.

; Identifiers

((identifier) @type
  (#match? @type "^[A-Z]"))

((identifier) @constant
  (#match? @constant "^[A-Z][A-Z0-9_]+$"))

((identifier) @constant.builtin
  (#any-of? @constant.builtin "true" "false" "null"))

((identifier) @keyword
  (#any-of? @keyword "break" "continue"))

; Types

(user_type (identifier) @type)
(type_alias type: (identifier) @type)
(class_declaration name: (identifier) @type)
(object_declaration name: (identifier) @type)
(companion_object name: (identifier) @type)
(type_parameter (identifier) @type)
(enum_entry (identifier) @constant)

"dynamic" @type.builtin

; Properties

(navigation_expression (identifier) @property .)
(value_argument (identifier) @property "=")

; Functions

(function_declaration name: (identifier) @function)
(call_expression (identifier) @function)
(call_expression (navigation_expression (identifier) @function .))
(callable_reference (identifier) @function)

; Annotations and labels

(annotation "@" @attribute)
(annotation (user_type (identifier) @attribute))
(annotation (constructor_invocation (user_type (identifier) @attribute)))
(file_annotation "@" @attribute)
(file_annotation (user_type (identifier) @attribute))
(file_annotation (constructor_invocation (user_type (identifier) @attribute)))
(use_site_target) @attribute

(label) @label

; Keywords

[
  (class_modifier)
  (function_modifier)
  (property_modifier)
  (visibility_modifier)
  (inheritance_modifier)
  (member_modifier)
  (parameter_modifier)
  (platform_modifier)
  (reification_modifier)
  (variance_modifier)
] @keyword

[
  "package"
  "import"
  "class"
  "interface"
  "fun"
  "object"
  "companion"
  "val"
  "var"
  "typealias"
  "constructor"
  "init"
  "by"
  "where"
  "get"
  "set"
  "if"
  "else"
  "when"
  "for"
  "while"
  "do"
  "try"
  "catch"
  "finally"
  "throw"
  "return"
  "return@"
  "in"
  "!in"
  "is"
  "!is"
  "as"
  "as?"
  "suspend"
] @keyword

(this_expression) @variable.builtin
(super_expression "super" @variable.builtin)
(super_expression "super@" @variable.builtin)
(constructor_delegation_call ["this" "super"] @variable.builtin)

; Literals

[
  (string_literal)
  (multiline_string_literal)
  (character_literal)
] @string

(interpolation) @embedded
(interpolation ["$" "${" "}"] @punctuation.special)

(escape_sequence) @escape

[
  (number_literal)
  (float_literal)
] @number

[
  (line_comment)
  (block_comment)
  (shebang)
] @comment

; Operators and punctuation

[
  "!"
  "!!"
  "!="
  "!=="
  "%"
  "%="
  "&"
  "&&"
  "*"
  "*="
  "+"
  "++"
  "+="
  "-"
  "--"
  "-="
  "->"
  ".."
  "..<"
  "/"
  "/="
  "<="
  "="
  "=="
  "==="
  ">="
  "?:"
  "?."
  "::"
  "||"
] @operator

(binary_expression ["<" ">"] @operator)

["(" ")" "[" "]" "{" "}"] @punctuation.bracket

(type_arguments ["<" ">"] @punctuation.bracket)
(type_parameters ["<" ">"] @punctuation.bracket)

["." "," ";" ":" "?"] @punctuation.delimiter
