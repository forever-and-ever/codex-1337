# Input

```json
{
  "type": "text",
  "props": {"color": "#B04A00"},
  "children": [
    "Run ",
    {"type": "code", "children": ["npm ", {"type": "text", "children": ["test"]}]},
    {"type": "text", "children": [" locally"]}
  ]
}
```

# Render(21,2) @ ce5efcaeff6db95b609844e4618ebc299e4cebed40d25c86426c08dd2c4199ae

```
Run npm test locally
```

## Styles

```
[
  {"at":[0,0],"text":"Run ","fg":"#b04a00"},
  {"at":[4,0],"text":"npm test","fg":"69","bg":"35"},
  {"at":[12,0],"text":" locally","fg":"#b04a00"}
]
```

# Render(12,3) at-code-boundary @ 007ee9d5b635f8b5953bef022ab2af4902c22f491d76af322ce2c10c420375fe

```
Run npm test
locally
```

## Styles

```
[
  {"at":[0,0],"text":"Run ","fg":"#b04a00"},
  {"at":[4,0],"text":"npm test","fg":"69","bg":"35"},
  {"at":[0,1],"text":"locally","fg":"#b04a00"}
]
```

# Render(11,3) below-code-boundary @ 2608176bddbe79f12d89ebd9dc4725491fba9abf2e4143fce13428ccc4e8514c

```
Run npm
test
locally
```

## Styles

```
[
  {"at":[0,0],"text":"Run ","fg":"#b04a00"},
  {"at":[4,0],"text":"npm ","fg":"69","bg":"35"},
  {"at":[0,1],"text":"test","fg":"69","bg":"35"},
  {"at":[0,2],"text":"locally","fg":"#b04a00"}
]
```
