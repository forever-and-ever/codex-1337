# Input

```json
{
  "type": "col",
  "props": {"gap": 1},
  "children": [
    {
      "type": "col",
      "props": {"gap": 1},
      "children": [
        {"type": "text", "children": ["Inline column"]},
        {"type": "badge", "children": ["nested"]}
      ]
    }
  ]
}
```

# Render(13,4) @ 51b0567aaf95857d7d592f1b641ce6e126ca3a0d1e6a120ab97d8b7cdb827a3b

```
Inline column

 nested
```

## Styles

```
[
  {"at":[0,2],"text":" nested ","fg":"65","bg":"#2f2f2f"}
]
```

# Render(12,5) one-short @ 0bc31a16556e6889294df364f985a90d9728ccf482a129caf87725f5a14e055c

```
Inline
column

 nested
```

## Styles

```
[
  {"at":[0,3],"text":" nested ","fg":"65","bg":"#2f2f2f"}
]
```
