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

# Render(13,4) @ 232a7f443adfcc3fa6d17c9b36ef9cfb4b77ecf5df5864d80773a465eddfbd33

```
Inline column

 nested
```

## Styles

```
[
  {"at":[0,2],"text":" nested ","fg":"65","bg":"#222822"}
]
```

# Render(12,5) one-short @ 1c9dc3458bda0c4b2e23b57f84ec0c8cbb27143078fd66407e0f9c219317ce4d

```
Inline
column

 nested
```

## Styles

```
[
  {"at":[0,3],"text":" nested ","fg":"65","bg":"#222822"}
]
```
