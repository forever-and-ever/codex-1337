# Input

```json
{
  "type": "text",
  "children": [
    "Inline ",
    {"type": "code", "children": ["const ok = true"]},
    " code."
  ]
}
```

# Render(29,2) @ eea40a85b29b7c08be9055b26544b44182ae80bf65bca26d1ef687040d1c9548

```
Inline const ok = true code.
```

## Styles

```
[
  {"at":[7,0],"text":"const ok = true","fg":"69","bg":"35"}
]
```

# Render(22,3) at-code-boundary @ cae03fadf9c7e0340f97ac641737280b768b40b83ca8376bb14fcfa3c0065136

```
Inline const ok = true
code.
```

## Styles

```
[
  {"at":[7,0],"text":"const ok = true","fg":"69","bg":"35"}
]
```

# Render(21,3) below-code-boundary @ d26ce35fd36a41d352c75ffb3f21e7dddc0efde5f0cd836fc2e7e5a77e60f27a

```
Inline const ok =
true code.
```

## Styles

```
[
  {"at":[7,0],"text":"const ok = ","fg":"69","bg":"35"},
  {"at":[0,1],"text":"true","fg":"69","bg":"35"}
]
```
