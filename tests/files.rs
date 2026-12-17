//! The files of the tests: those of test/yaml of duckdb_yaml (MIT License, Copyright (c) 2024-2026 Teague Sterling),
//! by their path there.

pub const FILES: &[(&str, &str)] = &[
    (
        "simple.yaml",
        r#"name: John
age: 30
is_active: true
"#,
    ),
    (
        "nested.yaml",
        r#"person:
  name: John Doe
  age: 30
  is_active: true
"#,
    ),
    (
        "lists.yaml",
        r#"tags:
  - developer
  - mentor
  - designer
numbers:
  - 1
  - 2
  - 3
"#,
    ),
    (
        "complex.yaml",
        r#"person:
  name: John Doe
  addresses:
    - street: 123 Main St
      city: Metropolis
      zip: "12345"
    - street: 456 Work Blvd
      city: Gotham
      zip: "67890"
"#,
    ),
    (
        "empty_list.yaml",
        r#"list_column: []
"#,
    ),
    (
        "multi_basic.yaml",
        r#"---
id: 1
name: John
---
id: 2
name: Jane
---
id: 3
name: Bob
"#,
    ),
    (
        "multi_mixed.yaml",
        r#"---
id: 1
name: John
age: 30
---
id: 2
name: Jane
role: Developer
---
id: 3
name: Bob
department: IT
manager: true
"#,
    ),
    (
        "multi_frontmatter.yaml",
        r#"---
# Frontmatter document - metadata for the file
title: User Database
version: 1.0
author: John Doe
---
id: 1
name: Alice
role: admin
---
id: 2
name: Bob
role: user
---
id: 3
name: Charlie
role: user
"#,
    ),
    (
        "sequence_basic.yaml",
        r#"- id: 1
  name: John
  age: 30
- id: 2
  name: Jane
  age: 28
- id: 3
  name: Bob
  age: 35
"#,
    ),
    (
        "sequence_mixed.yaml",
        r#"- id: 1
  name: John
  department: Engineering
- id: 2
  name: Jane
  role: Manager
- id: 3
  name: Bob
  skills:
    - Programming
    - Design
"#,
    ),
    (
        "mixed_sequence_doc.yaml",
        r#"---
id: 100
name: Document
---
- id: 1
  name: Sequence Item 1
- id: 2
  name: Sequence Item 2
"#,
    ),
    (
        "only_empty_maps.yaml",
        r#"{}
---
{}
"#,
    ),
    (
        "partial_invalid.yaml",
        r#"valid: true
invalid: : : :
---
id: 1
name: Recovered
"#,
    ),
    (
        "invalid.yaml",
        r#"valid: true
invalid: : : :
"#,
    ),
    (
        "quoted_scalars.yaml",
        r#"plain_int: 123
dq_int: "123"
sq_int: '123'
plain_float: 0.5
dq_float: "0.5"
sq_float: '0.5'
plain_bool: true
dq_bool: "true"
sq_bool: 'yes'
plain_date: 2024-01-15
dq_date: "2024-01-15"
tagged: !!str 7
"#,
    ),
    (
        "duplicate_keys.yaml",
        r#"a: 1
a: 2
b: 3
"#,
    ),
    (
        "cross_row_widening.yaml",
        r#"- count: 5
  ratio: 1
  mixed: 1
- count: 5000
  ratio: 2.5
  mixed: hello
"#,
    ),
    (
        "type_detection_proper.yaml",
        r#"integers: [1, 42, -123, 0]
floats: [3.14, -2.5, 1.0, 0.0, .inf, -.inf]
booleans: [true, false, True, False, TRUE, FALSE]
dates: ["2023-12-25", "1990-01-01", "2000-02-29"]
timestamps: ["2023-12-25 10:30:00", "1990-01-01T12:00:00", "2000-02-29 23:59:59"]
times: ["10:30:00", "23:59:59", "00:00:00"]
nulls: [null, ~]
strings: ["hello", "world", "2023-not-a-date", "123abc"]
mixed_types: [1, "hello", true, 3.14, null]
"#,
    ),
    (
        "records_test.yaml",
        r#"# Test case for issue #22: records parameter
default_owner: teaguesterling
version: "1.0"
projects:
  - name: project1
    description: First project
    status: active
  - name: project2
    description: Second project
    status: inactive
  - name: project3
    description: Third project
"#,
    ),
    (
        "records_nested.yaml",
        r#"# Test case for issue #22: nested records path
metadata:
  created: 2024-01-15
  author: test
data:
  items:
    - id: 1
      value: first
    - id: 2
      value: second
    - id: 3
      value: third
"#,
    ),
    (
        "null_documents/comment_only.yaml",
        r#"---
kind: A
---
# Source: chart/templates/empty.yaml
---
kind: B
---
kind: C
"#,
    ),
    (
        "null_documents/explicit_null.yaml",
        r#"kind: A
---
~
---
kind: B
"#,
    ),
    (
        "null_documents/leading.yaml",
        r#"---
---
kind: A
"#,
    ),
    (
        "null_documents/trailing.yaml",
        r#"kind: A
---
kind: B
---
"#,
    ),
    (
        "null_documents/two_columns.yaml",
        r#"a: 1
b: x
---
~
---
a: 2
b: y
"#,
    ),
    (
        "null_documents/sequence_items.yaml",
        r#"- a: 1
- ~
- a: 2
"#,
    ),
    (
        "null_documents/scalars.yaml",
        r#"1
---
~
---
2
"#,
    ),
    (
        "null_documents/mixed.yaml",
        r#"a: 1
---
5
---
~
"#,
    ),
    (
        "null_documents/only_null.yaml",
        r#"---
---
"#,
    ),
    (
        "null_documents/null_after_sample.yaml",
        r#"a: 1
---
~
"#,
    ),
    (
        "frontmatter/post1.md",
        r#"---
title: My First Blog Post
author: John Doe
date: 2024-01-15
tags:
  - programming
  - duckdb
draft: false
---

# My First Blog Post

This is the content of my blog post.
"#,
    ),
    (
        "frontmatter/post2.md",
        r#"---
title: Second Post
author: Jane Smith
date: 2024-02-20
tags:
  - sql
category: tutorials
featured: true
---

# Second Post

Another blog post with different frontmatter fields.
"#,
    ),
    (
        "frontmatter/post3.md",
        r#"---
title: Third Post
author: Bob Wilson
date: 2024-03-10
tags:
  - yaml
  - extensions
draft: true
reading_time: 5
custom_field: some value
---

# Third Post

This post has even more different fields.
"#,
    ),
    (
        "frontmatter/notes.txt",
        r#"---
title: Meeting Notes
date: 2024-03-15
attendees:
  - Alice
  - Bob
  - Charlie
action_items: 3
---

Meeting Notes - Q1 Planning

Discussed roadmap for next quarter.

Action Items:
1. Alice to prepare budget proposal
2. Bob to review technical specs
3. Charlie to schedule follow-up
"#,
    ),
    (
        "frontmatter/doc.rst",
        r#"---
title: API Reference
author: Documentation Team
version: 2.1.0
tags:
  - api
  - reference
toc: true
---

API Reference
=============

This document describes the API endpoints.

Endpoints
---------

GET /users
    Returns a list of users.

POST /users
    Creates a new user.
"#,
    ),
    (
        "frontmatter/page.mdx",
        r#"---
title: Interactive Documentation
sidebar_label: Getting Started
sidebar_position: 1
tags:
  - tutorial
  - beginner
---

import { Button } from '@site/src/components';

# Getting Started

Welcome to our interactive documentation.

<Button onClick={() => alert('Hello!')}>Click Me</Button>

## Next Steps

Continue to the next section to learn more.
"#,
    ),
    (
        "frontmatter/component.astro",
        r#"---
title: Card Component
component: Card
props:
  - title
  - description
  - image
slot: true
---
<article class="card">
    <img src={image} alt={title} />
    <h2>{title}</h2>
    <p>{description}</p>
    <slot />
</article>
"#,
    ),
    (
        "frontmatter/template.njk",
        r#"---
title: Base Template
layout: base
description: Main layout template for all pages
author: Web Team
---
<!DOCTYPE html>
<html lang="en">
<head>
    <meta charset="UTF-8">
    <title>{{ title }}</title>
</head>
<body>
    {{ content | safe }}
</body>
</html>
"#,
    ),
    (
        "frontmatter/empty_block.md",
        r#"---
---
Body line one.

---

leaked_field: should not be parsed as frontmatter
"#,
    ),
];

/// The text of a file.
pub fn file(name: &str) -> &'static str {
    let found = FILES.iter().find(|(path, _)| *path == name);
    found.unwrap_or_else(|| panic!("no file {name}")).1
}
