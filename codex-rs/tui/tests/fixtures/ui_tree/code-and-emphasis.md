# Input

```json
{
  "type": "text",
  "children": [
    "The main difference is ",
    {"type": "bold", "children": ["width"]},
    ". A ",
    {"type": "code", "children": ["205/65R15"]},
    " tire is ",
    {"type": "bold", "children": ["10 mm wider"]},
    " than a ",
    {"type": "code", "children": ["195/65R15"]},
    " tire."
  ]
}
```

# Render(54,3) @ f05bac95a3f4c860146241f951187e6b06fab08da7f0febdd8c8caea1434ae5e

```
The main difference is width. A 205/65R15 tire is 10
mm wider than a 195/65R15 tire.
```

## Styles

```
[
  {"at":[23,0],"text":"width","modifiers":["BOLD"]},
  {"at":[32,0],"text":"205/65R15","fg":"69","bg":"35"},
  {"at":[50,0],"text":"10","modifiers":["BOLD"]},
  {"at":[0,1],"text":"mm wider","modifiers":["BOLD"]},
  {"at":[16,1],"text":"195/65R15","fg":"69","bg":"35"}
]
```

# Render(35,4) narrow @ 991678263c0dfef6fa764624046ea9431e426ae28265a7f3122c29ecc815bed8

```
The main difference is width. A
205/65R15 tire is 10 mm wider than
a 195/65R15 tire.
```

## Styles

```
[
  {"at":[23,0],"text":"width","modifiers":["BOLD"]},
  {"at":[0,1],"text":"205/65R15","fg":"69","bg":"35"},
  {"at":[18,1],"text":"10 mm wider","modifiers":["BOLD"]},
  {"at":[2,2],"text":"195/65R15","fg":"69","bg":"35"}
]
```

# Render(30,4) narrower @ b7221e9657941cbaea3b82ef747e76093a333ad9266cbfa3fb5f8966fba86ad5

```
The main difference is width.
A 205/65R15 tire is 10 mm
wider than a 195/65R15 tire.
```

## Styles

```
[
  {"at":[23,0],"text":"width","modifiers":["BOLD"]},
  {"at":[2,1],"text":"205/65R15","fg":"69","bg":"35"},
  {"at":[20,1],"text":"10 mm","modifiers":["BOLD"]},
  {"at":[0,2],"text":"wider","modifiers":["BOLD"]},
  {"at":[13,2],"text":"195/65R15","fg":"69","bg":"35"}
]
```
