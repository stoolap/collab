// The ready colour schemes come from iTerm2-Color-Schemes or their authors.
// See web/tools/console-schemes-licenses.txt for sources and licence notices.

/** What each colour of a row below is, as console.css names it. The last 16 are the colours that programs use. */
const PARTS = ["background", "foreground", "cursor", "cursor-text", "selection", "selection-text", ...Array.from({ length: 16 }, (_, index) => String(index))];

/** @type {Record<string, string>} */
const ROWS = {
  "Catppuccin Latte": "eff1f5 4c4f69 dc8a78 eff1f5 dc8a78 eff1f5 bcc0cc d20f39 40a02b df8e1d 1e66f5 ea76cb 179299 5c5f77 acb0be e7103f 46b02f e49931 3878f6 ef95d7 19a1a8 6c6f85",
  "Catppuccin Mocha": "1e1e2e cdd6f4 f5e0dc 1e1e2e f5e0dc 1e1e2e 45475a f38ba8 a6e3a1 f9e2af 89b4fa f5c2e7 94e2d5 bac2de 585b70 f7aec2 c2ecbf fcd682 aeccfc f398da b1eae1 a6adc8",
  "Dracula": "282a36 f8f8f2 f8f8f2 282a36 44475a ffffff 21222c ff5555 50fa7b f1fa8c bd93f9 ff79c6 8be9fd f8f8f2 6272a4 ff6e6e 69ff94 ffffa5 d6acff ff92df a4ffff ffffff",
  "Nord": "2e3440 d8dee9 eceff4 282828 eceff4 4c566a 3b4252 bf616a a3be8c ebcb8b 81a1c1 b48ead 88c0d0 e5e9f0 596377 bf616a a3be8c ebcb8b 81a1c1 b48ead 8fbcbb eceff4",
  "One Half Dark": "282c34 dcdfe4 a3b3cc e9ecf1 474e5d dcdfe4 282c34 e06c75 98c379 e5c07b 61afef c678dd 56b6c2 dcdfe4 5d677a e06c75 98c379 e5c07b 61afef c678dd 56b6c2 dcdfe4",
  "One Half Light": "fafafa 383a42 a5b4e5 383a42 bfceff 383a42 383a42 e45649 50a14f c18401 0184bc a626a4 0997b3 bababa 4f525e e06c75 98c379 d8b36e 61afef c678dd 56b6c2 ffffff",
  "Rosé Pine": "191724 e0def4 e0def4 191724 403d52 e0def4 26233a eb6f92 31748f f6c177 9ccfd8 c4a7e7 ebbcba e0def4 6e6a86 eb6f92 31748f f6c177 9ccfd8 c4a7e7 ebbcba e0def4",
  "Rosé Pine Dawn": "faf4ed 575279 575279 faf4ed dfdad9 575279 f2e9e1 b4637a 286983 ea9d34 56949f 907aa9 d7827e 575279 9893a5 b4637a 286983 ea9d34 56949f 907aa9 d7827e 575279",
  "Solarized Dark": "002b36 839496 839496 073642 073642 93a1a1 073642 dc322f 859900 b58900 268bd2 d33682 2aa198 eee8d5 335e69 cb4b16 586e75 657b83 839496 6c71c4 93a1a1 fdf6e3",
  "Solarized Light": "fdf6e3 657b83 657b83 eee8d5 eee8d5 586e75 073642 dc322f 859900 b58900 268bd2 d33682 2aa198 bbb5a2 002b36 cb4b16 586e75 657b83 839496 6c71c4 93a1a1 fdf6e3",
  "Apprentice": "262626 bcbcbc bcbcbc 262626 444444 bcbcbc 1c1c1c af5f5f 5f875f 87875f 5f87af 5f5f87 5f8787 6c6c6c 444444 ff8700 87af87 ffffaf 87afd7 8787af 5fafaf ffffff",
  "Atom One Dark": "21252b abb2bf 528bff 21252b 323844 abb2bf 21252b e06c75 98c379 e5c07b 61afef c678dd 56b6c2 abb2bf 767676 e06c75 98c379 e5c07b 61afef c678dd 56b6c2 abb2bf",
  "Atom One Light": "fafafa 383a42 526fff ffffff d0dffc 2a2c33 000000 de3e35 3f953a d2b67c 2f5af3 950095 0184bc bbbbbb 000000 de3e35 3f953a d2b67c 2f5af3 a00095 0184bc ffffff",
  "Ayu": "0d1017 bebcb5 e6b450 0d1017 172e51 bebcb5 1b1f29 f06b73 70bf56 fdb04c 4fbfff d0a1ff 93e2c8 c7c7c7 686868 f07178 aad94c ffb454 59c2ff d2a6ff 95e6cb ffffff",
  "Ayu Light": "f8f9fa 5b6066 f29718 f8f9fa d3e1f5 5b6066 000000 f06b6c 6cbf43 e7a100 21a1e2 a176cb 4abc96 c7c7c7 686868 f07171 86b300 eba400 22a4e6 a37acc 4cbf99 d1d1d1",
  "Ayu Mirage": "1f2430 cccac2 ffcc66 1f2430 409fff 1f2430 171b24 ed8274 87d96c facc6e 6dcbfa dabafa 90e1c6 c7c7c7 686868 f28779 d5ff80 ffd173 73d0ff dfbfff 95e6cb ffffff",
  "Carbonfox": "161616 f2f4f8 f2f4f8 161616 2a2a2a f2f4f8 282828 ee5396 25be6a 08bdba 78a9ff be95ff 33b1ff dfdfe0 484848 f16da6 46c880 2dc7c4 8cb6ff c8a5ff 52bdff e4e4e5",
  "Catppuccin Frappe": "303446 c6d0f5 f2d5cf 303446 f2d5cf 303446 51576d e78284 a6d189 e5c890 8caaee f4b8e4 81c8be b5bfe2 626880 eda0a2 b9dba2 ecd7ae adc2f3 f38ed8 98d2ca a5adce",
  "Catppuccin Macchiato": "24273a cad3f5 f4dbd6 24273a f4dbd6 24273a 494d64 ed8796 a6da95 eed49f 8aadf4 f5bde6 8bd5ca b8c0e0 5b6078 f2a7b2 bde3b0 f4e3c1 adc5f7 f493da a5ded6 a5adcb",
  "Dawnfox": "faf4ed 575279 575279 faf4ed d0d8d8 575279 575279 b4637a 618774 ea9d34 286983 907aa9 56949f e5e9f0 5f5695 c26d85 629f81 eea846 2d81a3 9a80b9 5ca7b4 e6ebf3",
  "Dayfox": "f6f2ee 3d2b5a 3d2b5a f6f2ee e7d2be 3d2b5a 352c24 a5222f 396847 ac5402 2848a9 6e33ce 287980 f2e9e1 534c45 b3434e 577f63 b86e28 4863b6 8452d5 488d93 f4ece6",
  "Deus": "2c323b eaeaea eaeaea 2c323b 666666 eaeaea 242a32 d54e53 98c379 e5c07b 83a598 c678dd 70c0ba eaeaea 666666 ec3e45 90c966 edbf69 73ba9f c858e9 2bcec2 ffffff",
  "Duckbones": "0e101a ebefc0 edf2c2 0e101a 37382d ebefc0 0e101a e03600 5dcd97 e39500 00a3cb 795ccc 00a3cb ebefc0 444860 ff4821 58db9e f6a100 00b4e0 b3a1e6 00b4e0 b3b692",
  "Duskfox": "232136 e0def4 e0def4 232136 433c59 e0def4 393552 eb6f92 a3be8c f6c177 569fba c4a7e7 9ccfd8 e0def4 47407d f083a2 b1d196 f9cb8c 65b1cd ccb1ed a6dae3 e2e0f7",
  "Everforest Dark Hard": "1e2326 d3c6aa e69875 4c3743 4c3743 d3c6aa 7a8478 e67e80 a7c080 dbbc7f 7fbbb3 d699b6 83c092 f2efdf a6b0a0 f85552 8da101 dfa000 3a94c5 df69ba 35a77c fffbef",
  "Everforest Dark Med": "232a2e d3c6aa e69875 543a48 543a48 d3c6aa 7a8478 e67e80 a7c080 dbbc7f 7fbbb3 d699b6 83c092 f2efdf a6b0a0 f85552 8da101 dfa000 3a94c5 df69ba 35a77c fffbef",
  "Everforest Dark Soft": "293136 d3c6aa e69875 5c3f4f 5c3f4f d3c6aa 7a8478 e67e80 a7c080 dbbc7f 7fbbb3 d699b6 83c092 f2efdf a6b0a0 f85552 8da101 dfa000 3a94c5 df69ba 35a77c fffbef",
  "Everforest Light Hard": "f2efdf 5c6a72 f57d26 f0f2d4 f0f2d4 5c6a72 7a8478 e67e80 a7c080 dbbc7f 7fbbb3 d699b6 83c092 f2efdf a6b0a0 f85552 8da101 dfa000 3a94c5 df69ba 35a77c fffbef",
  "Everforest Light Med": "efebd4 5c6a72 f57d26 eaedc8 eaedc8 5c6a72 7a8478 e67e80 a7c080 dbbc7f 7fbbb3 d699b6 83c092 f2efdf a6b0a0 f85552 8da101 dfa000 3a94c5 df69ba 35a77c fffbef",
  "Everforest Light Soft": "e5dfc5 5c6a72 f57d26 e1e4bd e1e4bd 5c6a72 7a8478 e67e80 a7c080 dbbc7f 7fbbb3 d699b6 83c092 f2efdf a6b0a0 f85552 8da101 dfa000 3a94c5 df69ba 35a77c fffbef",
  "GitHub Dark Colorblind": "0d1117 f0f6fc 58a6ff 58a6ff f0f6fc 0d1117 2f3742 f0883e 58a6ff d29922 58a6ff be8fff 39c5cf f0f6fc 656c76 ffa657 79c0ff e3b341 79c0ff d2a8ff 56d4dd ffffff",
  "GitHub Dark Default": "0d1117 f0f6fc 2f81f7 2f81f7 f0f6fc 0d1117 2f3742 ff7b72 3fb950 d29922 58a6ff be8fff 39c5cf f0f6fc 656c76 ffa198 56d364 e3b341 79c0ff d2a8ff 56d4dd ffffff",
  "GitHub Dark Dimmed": "212830 d1d7e0 539bf5 539bf5 d1d7e0 212830 2f3742 f47067 57ab5a c69026 539bf5 b083f0 39c5cf f0f6fc 656c76 ff938a 6bc46d daaa3f 6cb6ff dcbdfb 56d4dd cdd9e5",
  "GitHub Dark High Contrast": "010409 ffffff 71b7ff 71b7ff ffffff 010409 7a828e ff9492 28d751 f0b72f 71b7ff cb9eff 39c5cf f0f6fc 9ea7b3 ffb1af 4ae168 f7c843 91cbff dbb7ff 56d4dd ffffff",
  "GitHub Light Colorblind": "ffffff 1f2328 0969da 0969da 1f2328 ffffff 1f2328 bc4c00 0550ae 4d2d00 0969da 8250df 1b7c83 59636e 393f46 953800 0969da 633c01 218bff a475f9 3192aa 818b98",
  "GitHub Light Default": "ffffff 1f2328 0969da 0969da 1f2328 ffffff 1f2328 cf222e 116329 4d2d00 0969da 8250df 1b7c83 59636e 393f46 a40e26 1a7f37 633c01 218bff a475f9 3192aa 818b98",
  "GitHub Light High Contrast": "ffffff 010409 0349b4 0349b4 010409 ffffff 010409 a0111f 024c1a 3f2200 0349b4 622cbc 1b7c83 59636e 393f46 86061d 055d20 4e2c00 1168e3 844ae7 3192aa 818b98",
  "Gotham": "0a0d10 89c8c3 89c8c3 212f3f 1c424e d9d9d9 0a0d10 b31e1e 269a76 e7a634 154253 3d3f53 29728c 89c8c3 0e1115 c65429 89c8c3 1c424e 0b2939 757895 498b9b cae7e4",
  "Gotham Noir - Arkham Slate": "1d1f21 dad5c7 e6c15a 16181a 373e47 ece7da 1d1f21 e37370 88c082 e6c15a 80b0dc bc9cd9 74bfbd dad5c7 929690 ec918f a0cfa0 eed27e 9dc3e6 ceb4e5 92d1cf ece7da",
  "Gotham Noir - Batcomputer": "101215 dce0e5 f5d042 0e1013 2b3440 eff2f6 101215 ee6b78 56cca0 f5d042 72b4f5 bc9bf0 5ecad6 dce0e5 828a96 f68e99 73dcb5 fae06c 94c8fa ceb4f5 7fdae3 eff2f6",
  "Gotham Noir - Vengeance": "151417 ddd8d5 e5535c f8f4f5 3a2c33 f0ecea 151417 ef6c74 6ec798 e8be54 7baee6 be9ae6 6fc2ca ddd8d5 918994 f68e94 87d7ad f2ce74 9ac2ee cfb2ee 8ad2d9 f0ecea",
  "Gotham Noir - Year One": "15171a d8d6cf f0c946 111316 323a46 eceae4 15171a e86a74 63c794 f0c946 74aeeb b695e8 68c5ce d8d6cf 878d96 f28b94 7ed8a9 f7d96d 93c2f2 c8aef0 84d6de eceae4",
  "Gruvbox Dark": "282828 ebdbb2 ebdbb2 282828 665c54 ebdbb2 282828 cc241d 98971a d79921 458588 b16286 689d6a a89984 928374 fb4934 b8bb26 fabd2f 83a598 d3869b 8ec07c ebdbb2",
  "Gruvbox Dark Hard": "1d2021 ebdbb2 ebdbb2 1d2021 665c54 ebdbb2 1d2021 cc241d 98971a d79921 458588 b16286 689d6a a89984 928374 fb4934 b8bb26 fabd2f 83a598 d3869b 8ec07c ebdbb2",
  "Gruvbox Light": "fbf1c7 3c3836 3c3836 fbf1c7 3c3836 fbf1c7 fbf1c7 cc241d 98971a d79921 458588 b16286 689d6a 7c6f64 928374 9d0006 79740e b57614 076678 8f3f71 427b58 3c3836",
  "Gruvbox Light Hard": "f9f5d7 3c3836 3c3836 f9f5d7 3c3836 f9f5d7 f9f5d7 cc241d 98971a d79921 458588 b16286 689d6a 7c6f64 928374 9d0006 79740e b57614 076678 8f3f71 427b58 3c3836",
  "Gruvbox Material": "1d2021 d4be98 ffffff 000000 2b2c3f 7cfb70 141617 ea6926 c1d041 eecf75 6da3ec fd9bc1 fe9d6e ffffff 4c4c4c d3573b c1d041 eecf75 2c86ff fd9bc1 92a5df ffffff",
  "Gruvbox Material Dark": "282828 d4be98 d4be98 282828 d4be98 282828 282828 ea6962 a9b665 d8a657 7daea3 d3869b 89b482 d4be98 7c6f64 ea6962 a9b665 d8a657 7daea3 d3869b 89b482 ddc7a1",
  "Gruvbox Material Light": "fbf1c7 654735 654735 fbf1c7 654735 fbf1c7 fbf1c7 c14a4a 6c782e b47109 45707a 945e80 4c7a5d 654735 a89984 c14a4a 6c782e b47109 45707a 945e80 4c7a5d 4f3829",
  "Iceberg Dark": "161821 c6c8d1 c6c8d1 161821 c6c8d1 161821 1e2132 e27878 b4be82 e2a478 84a0c6 a093c7 89b8c2 c6c8d1 6b7089 e98989 c0ca8e e9b189 91acd1 ada0d3 95c4ce d2d4de",
  "Iceberg Light": "e8e9ec 33374c 33374c e8e9ec 33374c e8e9ec dcdfe7 cc517a 668e3d c57339 2d539e 7759b4 3f83a6 33374c 8389a3 cc3768 598030 b6662d 22478e 6845ad 327698 262a3f",
  "Kanagawa Dragon": "181616 c5c9c5 c8c093 181616 c5c9c5 181616 0d0c0c c4746e 8a9a7b c4b28a 8ba4b0 a292a3 8ea4a2 c8c093 a6a69c e46876 87a987 e6c384 7fb4ca 938aa9 7aa89f c5c9c5",
  "Kanagawa Lotus": "f2ecbc 545464 43436c f2ecbc 545464 f2ecbc 1f1f28 c84053 6f894e 77713f 4d699b b35b79 597b75 545464 8a8980 d7474b 6e915f 836f4a 6693bf 624c83 5e857a 43436c",
  "Kanagawa Wave": "1f1f28 dcd7ba dcd7ba 1f1f28 dcd7ba 1f1f28 090618 c34043 76946a c0a36e 7e9cd8 957fb8 6a9589 c8c093 727169 e82424 98bb6c e6c384 7fb4ca 938aa9 7aa89f dcd7ba",
  "Kanagawabones": "1f1f28 ddd8bb e6e0c2 1f1f28 49473e ddd8bb 1f1f28 e46a78 98bc6d e5c283 7eb3c9 957fb8 7eb3c9 ddd8bb 3c3c51 ec818c 9ec967 f1c982 7bc2df a98fd2 7bc2df a8a48d",
  "Light Owl": "fbfbfb 403f53 403f53 f6f6f6 e0e0e0 403f53 403f53 de3d3b 08916a e0af02 288ed7 d6438a 2aa298 f0f0f0 989fb1 de3d3b 08916a daaa01 288ed7 d6438a 2aa298 f0f0f0",
  "Lucario": "2b3e50 f8f8f2 e3bf21 e0be2e 19242f f8f8f8 4f4f4f ff6c60 fbb036 ffffb6 5796ed ff73fd 8ee478 eeeeee 4f4f4f fa6960 fbb036 feffb9 6b9fed fc6ffa 8ee478 ffffff",
  "Miasma": "222222 c2c2b0 c7c7c7 eeeeee e5c47b 000000 000000 685742 5f875f b36d43 78824b bb7744 c9a554 d7c483 666666 685742 5f875f b36d43 78824b bb7744 c9a554 d7c483",
  "Moonfly": "080808 bdbdbd 9e9e9e 080808 b2ceee 080808 323437 ff5454 8cc85f e3c78a 80a0ff cf87e8 79dac8 c6c6c6 949494 ff5189 36c692 c6c684 74b2ff ae81ff 85dc85 e4e4e4",
  "Neobones Dark": "0f191f c6d5cf ceddd7 0f191f 3a3e3d c6d5cf 0f191f de6e7c 90ff6b b77e64 8190d4 b279a7 66a5ad c6d5cf 334652 e8838f a0ff85 d68c67 92a0e2 cf86c1 65b8c1 98a39e",
  "Neobones Light": "e5ede6 202e18 202e18 e5ede6 ade48c 202e18 e5ede6 a8334c 567a30 944927 286486 88507d 3b8992 202e18 b3c6b6 94253e 3f5a22 803d1c 1d5573 7b3b70 2b747c 415934",
  "Night Owl": "011627 d6deeb 7e57c2 ffffff 5f7e97 dfe5ee 011627 ef5350 22da6e addb67 82aaff c792ea 21c7a8 ffffff 575656 ef5350 22da6e ffeb95 82aaff c792ea 7fdbca ffffff",
  "Nightfly": "011627 bdc1c6 9ca1aa 080808 b2ceee 080808 1d3b53 fc514e a1cd5e e7d37a 82aaff c792ea 7fdbca a1aab8 7c8f8f ff5874 21c7a8 ecc48d 82aaff ae81ff 7fdbca d6deeb",
  "Nightfox": "192330 cdcecf cdcecf 192330 2b3b51 cdcecf 393b44 c94f6d 81b29a dbc074 719cd6 9d79d6 63cdcf dfdfe0 575860 d16983 8ebaa4 e0c989 86abdc baa1e2 7ad5d6 e4e4e5",
  "Noctis": "052529 b2cacd b2cacd 052529 0f3a3f b2cacd 324a4d e66533 49e9a6 e4b781 49ace9 df769b 49d6e9 b2cacd 47686c e97749 60ebb1 e69533 60b6eb e798b3 60dbeb c1d4d7",
  "Noctis Azureus": "07273b becfda becfda 07273b 103850 becfda 28353e e66533 49e9a6 e4b781 49ace9 df769b 49d6e9 aec3d0 475e6c e97749 60ebb1 e69533 60b6eb e798b3 60dbeb becfda",
  "Noctis Bordo": "322a2d cbbec2 cbbec2 322a2d 4a3339 cbbec2 47393e e66533 49e9a6 e4b781 49ace9 df769b 49d6e9 b9acb0 69545b e97749 60ebb1 e69533 60b6eb e798b3 60dbeb cbbec2",
  "Noctis Hibernus": "f4f6f6 005661 005661 f4f6f6 d9e0e0 005661 003b42 e34e1c 00b368 f49725 0094f0 ff5792 00bdd6 8ca6a6 004d57 ff4000 00d17a ff8c00 0fa3ff ff6b9f 00cbe6 bbc3c4",
  "Noctis Lilac": "f2f1f8 0c006b 0c006b f2f1f8 d5d3e5 0c006b 0c006b e34e1c 00b368 f49725 0094f0 ff5792 00bdd6 8ca6a6 0f0080 ff4000 00d17a ff8c00 0fa3ff ff6b9f 00cbe6 bbc3c4",
  "Noctis Lux": "fef8ec 005661 005661 fef8ec f4e2b8 005661 003b42 e34e1c 00b368 f49725 0094f0 ff5792 00bdd6 8ca6a6 004d57 ff4000 00d17a ff8c00 0fa3ff ff6b9f 00cbe6 bbc3c4",
  "Noctis Minimus": "1b2932 c5cdd3 c5cdd3 1b2932 263c4a c5cdd3 182a35 c08872 72c09f c8a984 6196b8 c28097 72b7c0 c5cdd3 425866 ca8468 84c8ab d1aa7b 68a4ca c88da2 84c0c8 c5d1d3",
  "Noctis Obscuro": "031417 b2cacd b2cacd 031417 0d2a2f b2cacd 324a4d e66533 49e9a6 e4b781 49ace9 df769b 49d6e9 b2cacd 47686c e97749 60ebb1 e69533 60b6eb e798b3 60dbeb c1d4d7",
  "Noctis Sereno": "062e32 b2cacd b2cacd 062e32 0f4045 b2cacd 324a4d e66533 49e9a6 e4b781 49ace9 df769b 49d6e9 b2cacd 47686c e97749 60ebb1 e69533 60b6eb e798b3 60dbeb c1d4d7",
  "Noctis Uva": "292640 c5c2d6 c5c2d6 292640 35325a c5c2d6 302f3d e66533 49e9a6 e4b781 49ace9 df769b 49d6e9 b6b3cc 504e65 e97749 60ebb1 e69533 60b6eb e798b3 60dbeb c5c2d6",
  "Noctis Viola": "30243d ccbfd9 ccbfd9 30243d 3e3352 ccbfd9 362f3d e66533 49e9a6 e4b781 49ace9 df769b 49d6e9 bfafcf 594e65 e97749 60ebb1 e69533 60b6eb e798b3 60dbeb ccbfd9",
  "Nord Light": "e5e9f0 414858 88c0d0 3b4252 d8dee9 4c556a 3b4252 bf616a a3be8c ebcb8b 81a1c1 b48ead 88c0d0 d8dee9 4c566a bf616a a3be8c ebcb8b 81a1c1 b48ead 8fbcbb eceff4",
  "Nordfox": "2e3440 cdcecf cdcecf 2e3440 3e4a5b cdcecf 3b4252 bf616a a3be8c ebcb8b 81a1c1 b48ead 88c0d0 e5e9f0 465780 d06f79 b1d196 f0d399 8cafd2 c895bf 93ccdc e7ecf4",
  "Nordic": "242933 c0c8d8 c0c8d8 242933 3b4252 c0c8d8 191d24 bf616a a3be8c ebcb8b 5e81ac b48ead 8fbcbb c0c8d8 3b4252 c5727a b1c89d efd49f 5e81ac be9db8 9fc6c5 d8dee9",
  "Panda": "1f1f20 f3f3f3 ff4b82 1f1f20 00ffdb 1f1f20 2a2d32 ff2c6d 19f9d8 ffb86c 45a9f9 ff75b5 b084eb cdcdcd 757575 ff2c6d 19f9d8 ffcc95 6fc1ff ff9ac1 bcaafe e6e6e6",
  "Posterpole": "25222a c6c0b9 afb19d 25222a 4d4d4d afa79d 2c2c30 a97070 778c73 cc9166 6c7f93 b894af 8ea4a2 afa79d a5a59c bc8f8f 92a38f d9ac8c 8a99a8 ccb3c6 aabbba c6c0b9",
  "Posterpole Gray": "1f1f1f c6c0b9 afb19d 1f1f1f 4d4d4d afa79d 2c2c30 a97070 778c73 cc9166 6c7f93 b894af 8ea4a2 afa79d a5a59c bc8f8f 92a38f d9ac8c 8a99a8 ccb3c6 aabbba c6c0b9",
  "Rosé Pine Moon": "232136 e0def4 e0def4 232136 44415a e0def4 393552 eb6f92 3e8fb0 f6c177 9ccfd8 c4a7e7 ea9a97 e0def4 6e6a86 eb6f92 3e8fb0 f6c177 9ccfd8 c4a7e7 ea9a97 e0def4",
  "Seoul256 Dark": "3a3a3a d0d0d0 d0d0d0 3a3a3a 005f5f d0d0d0 4e4e4e d68787 5f865f d8af5f 85add4 d7afaf 87afaf d0d0d0 626262 d75f87 87af87 ffd787 add4fb ffafaf 87d7d7 e4e4e4",
  "Seoul256 Light": "dadada 4e4e4e 4e4e4e dadada afd7d7 4e4e4e 4e4e4e af5f5f 5f885f af8760 5f87ae 875f87 5f8787 e4e4e4 3a3a3a 870100 005f00 d8865f 0087af 87025f 008787 eeeeee",
  "Seoulbones Dark": "4b4b4b dddddd e2e2e2 4b4b4b 777777 dddddd 4b4b4b e388a3 98bd99 ffdf9b 97bdde a5a6c5 6fbdbe dddddd 6c6465 eb99b1 8fcd92 ffe5b3 a2c8e9 b2b3da 6bcacb a8a8a8",
  "Seoulbones Light": "e2e2e2 555555 555555 e2e2e2 cccccc 555555 e2e2e2 dc5284 628562 c48562 0084a3 896788 008586 555555 a5a0a1 be3c6d 487249 a76b48 006f89 7f4c7e 006f70 777777",
  "Sonokai": "2c2e34 e2e2e3 e2e2e3 2c2e34 414550 e2e2e3 181819 fc5d7c 9ed072 e7c664 76cce0 b39df3 f39660 e2e2e3 7f8490 fc5d7c 9ed072 e7c664 76cce0 b39df3 f39660 e2e2e3",
  "Sonokai Andromeda": "2b2d3a e1e3e4 e1e3e4 2b2d3a 3f445b e1e3e4 181a1c fb617e 9ed06c edc763 6dcae8 bb97ee f89860 e1e3e4 7e8294 fb617e 9ed06c edc763 6dcae8 bb97ee f89860 e1e3e4",
  "Sonokai Atlantis": "2a2f38 e1e3e4 e1e3e4 2a2f38 424b5b e1e3e4 181a1c ff6578 9dd274 eacb64 72cce8 ba9cf3 f69c5e e1e3e4 828a9a ff6578 9dd274 eacb64 72cce8 ba9cf3 f69c5e e1e3e4",
  "Sonokai Espresso": "312c2b e4e3e1 e4e3e1 312c2b 4e433f e4e3e1 1f1e1c f86882 a6cd77 f0c66f 81d0c9 9fa0e1 f08d71 e4e3e1 90817b f86882 a6cd77 f0c66f 81d0c9 9fa0e1 f08d71 e4e3e1",
  "Sonokai Maia": "273136 e1e2e3 e1e2e3 273136 414b53 e1e2e3 1c1e1f f76c7c 9cd57b e3d367 78cee9 baa0f8 f3a96a e1e2e3 82878b f76c7c 9cd57b e3d367 78cee9 baa0f8 f3a96a e1e2e3",
  "Sonokai Shusia": "2d2a2e e3e1e4 e3e1e4 2d2a2e 49464e e3e1e4 1a181a f85e84 9ecd6f e5c463 7accd7 ab9df2 ef9062 e3e1e4 848089 f85e84 9ecd6f e5c463 7accd7 ab9df2 ef9062 e3e1e4",
  "Srcery": "1c1b19 fce8c3 fbb829 1c1b19 fce8c3 1c1b19 1c1b19 ef2f27 519f50 fbb829 2c78bf e02c6d 0aaeb3 baa67f 918175 f75341 98bc37 fed06e 68a8e4 ff5c8f 2be4d0 fce8c3",
  "Tender": "282828 eeeeee eeeeee 282828 293b44 eeeeee 282828 f43753 c9d05c ffc24b b3deef d3b987 73cef4 eeeeee 1d1d1d f43753 c9d05c ffc24b b3deef d3b987 73cef4 ffffff",
  "Terafox": "152528 e6eaea e6eaea 152528 293e40 e6eaea 2f3239 e85c51 7aa4a1 fda47f 5a93aa ad5c7c a1cdd8 ebebeb 4e5157 eb746b 8eb2af fdb292 73a3b7 b97490 afd4de eeeeee",
  "TokyoNight": "1a1b26 c0caf5 c0caf5 15161e 33467c c0caf5 15161e f7768e 9ece6a e0af68 7aa2f7 bb9af7 7dcfff a9b1d6 414868 ff899d 9fe044 faba4a 8db0ff c7a9ff a4daff c0caf5",
  "TokyoNight Day": "e1e2e7 3760bf 3760bf e1e2e7 99a7df 3760bf e9e9ed f52a65 587539 8c6c3e 2e7de9 9854f1 007197 6172b0 a1a6c5 ff4774 5c8524 a27629 358aff a463ff 007ea8 3760bf",
  "TokyoNight Moon": "222436 c8d3f5 c8d3f5 222436 2d3f76 c8d3f5 1b1d2b ff757f c3e88d ffc777 82aaff c099ff 86e1fc 828bb8 444a73 ff8d94 c7fb6d ffd8ab 9ab8ff caabff b2ebff c8d3f5",
  "TokyoNight Night": "1a1b26 c0caf5 c0caf5 1a1b26 283457 c0caf5 15161e f7768e 9ece6a e0af68 7aa2f7 bb9af7 7dcfff a9b1d6 414868 ff899d 9fe044 faba4a 8db0ff c7a9ff a4daff c0caf5",
  "TokyoNight Storm": "24283b c0caf5 c0caf5 1d202f 364a82 c0caf5 1d202f f7768e 9ece6a e0af68 7aa2f7 bb9af7 7dcfff a9b1d6 414868 ff899d 9fe044 faba4a 8db0ff c7a9ff a4daff c0caf5",
  "Tomorrow": "ffffff 4d4d4c 4d4d4c ffffff d6d6d6 4d4d4c 000000 c82829 718c00 eab700 4271ae 8959a8 3e999f ffffff 000000 c82829 718c00 eab700 4271ae 8959a8 3e999f ffffff",
  "Tomorrow Night": "1d1f21 c5c8c6 c5c8c6 1d1f21 373b41 c5c8c6 000000 cc6666 b5bd68 f0c674 81a2be b294bb 8abeb7 ffffff 000000 cc6666 b5bd68 f0c674 81a2be b294bb 8abeb7 ffffff",
  "Tomorrow Night Blue": "002451 ffffff ffffff 003f8e 003f8e ffffff 000000 ff9da4 d1f1a9 ffeead bbdaff ebbbff 99ffff ffffff 000000 ff9da4 d1f1a9 ffeead bbdaff ebbbff 99ffff ffffff",
  "Tomorrow Night Bright": "000000 eaeaea eaeaea 000000 424242 eaeaea 000000 d54e53 b9ca4a e7c547 7aa6da c397d8 70c0b1 ffffff 000000 d54e53 b9ca4a e7c547 7aa6da c397d8 70c0b1 ffffff",
  "Tomorrow Night Eighties": "2d2d2d cccccc cccccc 2d2d2d 515151 cccccc 000000 f2777a 99cc99 ffcc66 6699cc cc99cc 66cccc ffffff 000000 f2777a 99cc99 ffcc66 6699cc cc99cc 66cccc ffffff",
  "Vimbones": "f0f0ca 353535 353535 f0f0ca d7d7d7 353535 f0f0ca a8334c 4f6c31 944927 286486 88507d 3b8992 353535 c6c6a3 94253e 3f5a22 803d1c 1d5573 7b3b70 2b747c 5c5c5c",
  "Zenbones": "f0edec 2c363c 2c363c f0edec cbd9e3 2c363c f0edec a8334c 4f6c31 944927 286486 88507d 3b8992 2c363c cfc1ba 94253e 3f5a22 803d1c 1d5573 7b3b70 2b747c 4f5e68",
  "Zenbones Dark": "1c1917 b4bdc3 c4cacf 1c1917 3d4042 b4bdc3 1c1917 de6e7c 819b69 b77e64 6099c0 b279a7 66a5ad b4bdc3 403833 e8838f 8bae68 d68c67 61abda cf86c1 65b8c1 888f94",
  "Zenburned": "404040 f0e4cf f3eadb 404040 746956 f0e4cf 404040 e3716e 819b69 b77e64 6099c0 b279a7 66a5ad f0e4cf 625a5b ec8685 8bae68 d68c67 61abda cf86c1 65b8c1 c0ab86",
  "Zenwritten Dark": "191919 bbbbbb c9c9c9 191919 404040 bbbbbb 191919 de6e7c 819b69 b77e64 6099c0 b279a7 66a5ad bbbbbb 3d3839 e8838f 8bae68 d68c67 61abda cf86c1 65b8c1 8e8e8e",
  "Zenwritten Light": "eeeeee 353535 353535 eeeeee d7d7d7 353535 eeeeee a8334c 4f6c31 944927 286486 88507d 3b8992 353535 c6c3c3 94253e 3f5a22 803d1c 1d5573 7b3b70 2b747c 5c5c5c",
};

/** The app's own colours (console.css), which follow its theme. */
export const COLLAB = "Collab";
/** The same colours, but always those of one theme. @type {Record<string, "light" | "dark">} */
const FIXED = { "Collab Light": "light", "Collab Dark": "dark" };
/** The app's own schemes, then the ready ones. */
export const OWN = [COLLAB, ...Object.keys(FIXED)];
export const NAMES = [...OWN, ...Object.keys(ROWS)];

/** The names of the ready schemes by their background, each group in the order of the alphabet. */
export function groups() {
  /** @type {{ Dark: string[], Light: string[] }} */
  const found = { Dark: [], Light: [] };
  for (const name of Object.keys(ROWS).sort((a, b) => a.localeCompare(b, "en"))) found[textOn(ROWS[name].slice(0, 6)) === "black" ? "Light" : "Dark"].push(name);
  return found;
}

/** What reads better on `color`: black, if its relative luminance (WCAG 2) is over 0.179. @param {string} color Six digits, as in a row. */
export function textOn(color) {
  const [red, green, blue] = [0, 2, 4].map(at => {
    const part = parseInt(color.slice(at, at + 2), 16) / 255;
    return part <= 0.04045 ? part / 12.92 : ((part + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * red + 0.7152 * green + 0.0722 * blue > 0.179 ? "black" : "white";
}

/** Give `screen` the colours of the scheme `name`. A name that is not in `NAMES` is `Collab`.
 * @param {HTMLElement} screen @param {string} name
 */
export function paint(screen, name) {
  for (const part of [...PARTS, "hit-now-text"]) screen.style.removeProperty(`--console-${part}`);
  const colors = Object.hasOwn(ROWS, name) ? ROWS[name].split(" ").map(color => `#${color}`) : Object.hasOwn(FIXED, name) ? own(screen, FIXED[name]) : [];
  colors.forEach((color, index) => screen.style.setProperty(`--console-${PARTS[index]}`, color));
  // On the yellow of a ready scheme, black or white reads better than the scheme's own background and text.
  if (Object.hasOwn(ROWS, name)) screen.style.setProperty("--console-hit-now-text", textOn(colors[PARTS.indexOf("3")].slice(1)));
}

/** The app's colours in `theme`. The styles find them for the whole page only, so it has that theme until they are read: nothing is drawn between.
 * @param {HTMLElement} screen @param {"light" | "dark"} theme
 */
function own(screen, theme) {
  const page = document.documentElement.dataset, now = page.liveTheme, probe = document.createElement("i");
  screen.append(probe);
  page.liveTheme = theme;
  const colors = PARTS.map(part => {
    probe.style.color = `var(--console-${part})`;
    return getComputedStyle(probe).color;
  });
  page.liveTheme = now;
  probe.remove();
  return colors;
}
