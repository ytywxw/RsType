//! 表情符号推荐、v 工具栏的符号/表情面板数据。

/// 常用符号面板（中文标点与常用数学/货币符号）。
pub const SYMBOLS: &[&str] = &[
    "，", "。", "？", "！", "、", "；", "：", "…", "——", "“", "”", "‘", "’", "（", "）", "【", "】",
    "《", "》", "「", "」", "￥", "·", "～", "×", "÷", "±", "≈", "≠", "≤", "≥", "∞", "°", "℃", "√",
    "①", "②", "③", "④", "⑤", "⑥", "⑦", "⑧", "⑨", "⑩", "★", "☆", "→", "←", "↑", "↓", "✓", "✗",
];

/// 常用表情面板。
pub const EMOJIS: &[&str] = &[
    "😀", "😄", "😂", "🤣", "😊", "😍", "🥰", "😘", "😎", "🤔", "😏", "😴", "😪", "😭", "😢", "😅",
    "😳", "😱", "😡", "😤", "😷", "🤝", "👍", "👎", "👌", "🙏", "👏", "💪", "✌️", "👋", "❤️", "💔",
    "🎉", "🎂", "🎁", "🌹", "🌸", "🌞", "🌙", "⭐", "🔥", "💧", "☀️", "🌧️", "❄️", "🌈", "🍚", "🍜",
    "🍔", "🍟", "🍕", "🍰", "☕", "🍵", "🍺", "🍎", "🍉", "🐱", "🐶", "🐼", "🐟", "🐷", "🐰", "🐻",
    "📱", "💻", "⌨️", "📚", "📖", "✏️", "🎵", "🎬", "📷", "⏰", "💰", "💼", "🏠", "🚗", "✈️", "🚄",
    "🚲", "⚽", "🏀", "🎮", "🧧", "💡", "🔑", "🔒", "🔔", "📌", "✅", "❌", "⚠️", "❓", "‼️", "💯",
];

const SUGGESTIONS: &[(&str, &str)] = &[
    ("笑", "😄"), ("哈哈", "😂"), ("开心", "😊"), ("高兴", "😄"), ("喜欢", "😍"), ("爱", "❤️"),
    ("爱心", "❤️"), ("吻", "😘"), ("酷", "😎"), ("思考", "🤔"), ("想", "🤔"), ("睡觉", "😴"),
    ("晚安", "🌙"), ("哭", "😭"), ("伤心", "😢"), ("难过", "😢"), ("尴尬", "😅"), ("害羞", "😳"),
    ("惊讶", "😱"), ("害怕", "😱"), ("生气", "😡"), ("愤怒", "😤"), ("口罩", "😷"), ("感冒", "🤒"),
    ("握手", "🤝"), ("合作", "🤝"), ("赞", "👍"), ("厉害", "👍"), ("棒", "👍"), ("加油", "💪"),
    ("努力", "💪"), ("谢谢", "🙏"), ("感谢", "🙏"), ("鼓掌", "👏"), ("你好", "👋"), ("再见", "👋"),
    ("胜利", "✌️"), ("心碎", "💔"), ("庆祝", "🎉"), ("恭喜", "🎉"), ("生日", "🎂"), ("快乐", "🎉"),
    ("礼物", "🎁"), ("玫瑰", "🌹"), ("花", "🌸"), ("太阳", "☀️"), ("晴天", "☀️"), ("月亮", "🌙"),
    ("晚安", "🌙"), ("星星", "⭐"), ("火", "🔥"), ("热", "🔥"), ("水", "💧"), ("下雨", "🌧️"),
    ("雨", "🌧️"), ("雪", "❄️"), ("彩虹", "🌈"), ("吃饭", "🍚"), ("好吃", "😋"), ("饿", "😋"),
    ("面", "🍜"), ("汉堡", "🍔"), ("披萨", "🍕"), ("蛋糕", "🍰"), ("咖啡", "☕"), ("茶", "🍵"),
    ("啤酒", "🍺"), ("苹果", "🍎"), ("西瓜", "🍉"), ("猫", "🐱"), ("狗", "🐶"), ("熊猫", "🐼"),
    ("鱼", "🐟"), ("猪", "🐷"), ("兔子", "🐰"), ("熊", "🐻"), ("手机", "📱"), ("电脑", "💻"),
    ("键盘", "⌨️"), ("书", "📚"), ("学习", "📖"), ("写", "✏️"), ("音乐", "🎵"), ("歌", "🎵"),
    ("电影", "🎬"), ("拍照", "📷"), ("相机", "📷"), ("时间", "⏰"), ("钱", "💰"), ("红包", "🧧"),
    ("工作", "💼"), ("家", "🏠"), ("房子", "🏠"), ("汽车", "🚗"), ("车", "🚗"), ("飞机", "✈️"),
    ("旅行", "✈️"), ("火车", "🚄"), ("高铁", "🚄"), ("自行车", "🚲"), ("足球", "⚽"), ("篮球", "🏀"),
    ("游戏", "🎮"), ("灯泡", "💡"), ("想法", "💡"), ("钥匙", "🔑"), ("锁", "🔒"), ("提醒", "🔔"),
    ("通知", "🔔"), ("正确", "✅"), ("对", "✅"), ("错误", "❌"), ("错", "❌"), ("警告", "⚠️"),
    ("注意", "⚠️"), ("疑问", "❓"), ("问号", "❓"), ("感叹", "❗"), ("厉害", "💯"), ("满分", "💯"),
    ("累", "😩"), ("困", "😴"), ("喝", "🍵"), ("酒", "🍺"), ("水果", "🍉"), ("蔬菜", "🥬"),
];

/// 为候选词推荐一个 emoji（精确匹配优先，其次包含关系取最长关键词）。
pub fn suggest(text: &str) -> Option<&'static str> {
    if text.is_empty() || text.chars().all(|c| !c.is_alphabetic() && !('\u{4e00}'..='\u{9fff}').contains(&c)) {
        return None;
    }
    for (k, e) in SUGGESTIONS {
        if *k == text {
            return Some(e);
        }
    }
    let mut best: Option<(usize, &'static str)> = None;
    for (k, e) in SUGGESTIONS {
        if k.chars().count() >= 2 && text.contains(k) {
            let len = k.chars().count();
            if best.map_or(true, |(l, _)| len > l) {
                best = Some((len, e));
            }
        }
    }
    best.map(|(_, e)| e)
}

const SYMBOL_SEARCH: &[(&str, &str)] = &[
    ("逗号 douhao comma ,", "，"), ("句号 juhao period .", "。"), ("问号 wenhao question ?", "？"),
    ("感叹号 gantanhao exclamation !", "！"), ("顿号 dunhao 、", "、"), ("分号 fenhao semicolon ;", "；"),
    ("冒号 maohao colon :", "："), ("省略号 shengluehao ellipsis …", "…"), ("破折号 pozhehao dash", "——"),
    ("左引号 yinhao quote", "“"), ("右引号 yinhao quote", "”"), ("单引号 danyinhao quote", "‘"),
    ("括号 kuohao bracket paren", "（"), ("方括号 fangkuohao bracket", "【"), ("书名号 shuminghao", "《》"),
    ("人民币 renminbi yuan money", "￥"), ("点 dian dot", "·"), ("波浪号 bolanghao tilde", "～"),
    ("乘号 chenghao times", "×"), ("除号 chuhao divide", "÷"), ("正负号 zhengfuhao", "±"),
    ("约等于 yuedengyu approx", "≈"), ("不等于 budengyu", "≠"), ("小于等于 xiaoyudengyu", "≤"),
    ("大于等于 dayudengyu", "≥"), ("无穷 wuqiong infinity", "∞"), ("度 du degree", "°"),
    ("摄氏度 sheshidu", "℃"), ("根号 genhao sqrt", "√"), ("星号 xinghao star", "★"),
    ("箭头 jiantou arrow", "→"), ("对勾 duigou check", "✓"), ("叉号 chahao cross", "✗"),
];

const EMOJI_SEARCH: &[(&str, &str)] = &[
    ("笑 xiao smile happy 开心", "😄"), ("哈哈 haha laugh", "😂"), ("微笑 weixiao", "😊"),
    ("爱 ai love heart 喜欢", "😍"), ("亲亲 qinqin kiss", "😘"), ("酷 ku cool", "😎"),
    ("思考 sikao think", "🤔"), ("睡觉 shuijiao sleep", "😴"), ("哭 ku cry sad", "😭"),
    ("伤心 shangxin sad", "😢"), ("尴尬 gaga", "😅"), ("害羞 haixiu", "😳"),
    ("惊讶 jingya surprise", "😱"), ("生气 shengqi angry", "😡"), ("口罩 kouzhao", "😷"),
    ("握手 woshou handshake", "🤝"), ("赞 zan like good 厉害", "👍"), ("差 cha dislike", "👎"),
    ("好 hao ok", "👌"), ("谢谢 xiexie thanks", "🙏"), ("鼓掌 guzhang clap", "👏"),
    ("加油 jiayou 努力", "💪"), ("胜利 shengli victory", "✌️"), ("你好 nihao hello wave 挥手", "👋"),
    ("心碎 xinsui", "💔"), ("庆祝 qingzhu 恭喜", "🎉"), ("生日 shengri", "🎂"), ("礼物 liwu gift", "🎁"),
    ("玫瑰 meigui rose", "🌹"), ("花 hua flower", "🌸"), ("太阳 taiyang sun", "☀️"),
    ("月亮 yueliang moon", "🌙"), ("星星 xingxing star", "⭐"), ("火 huo fire", "🔥"),
    ("水 shui water", "💧"), ("雨 yu rain", "🌧️"), ("雪 xue snow", "❄️"), ("彩虹 caihong", "🌈"),
    ("饭 fan rice food", "🍚"), ("面 mian noodle", "🍜"), ("汉堡 hanbao burger", "🍔"),
    ("蛋糕 dangao cake", "🍰"), ("咖啡 kafei coffee", "☕"), ("茶 cha tea", "🍵"),
    ("啤酒 pijiu beer", "🍺"), ("苹果 pingguo apple", "🍎"), ("西瓜 xigua", "🍉"),
    ("猫 mao cat", "🐱"), ("狗 gou dog", "🐶"), ("熊猫 xiongmao panda", "🐼"), ("鱼 yu fish", "🐟"),
    ("猪 zhu pig", "🐷"), ("兔 tu rabbit", "🐰"), ("手机 shouji phone", "📱"),
    ("电脑 diannao computer", "💻"), ("书 shu book", "📚"), ("学习 xuexi study", "📖"),
    ("音乐 yinyue music", "🎵"), ("电影 dianying movie", "🎬"), ("相机 xiangji camera", "📷"),
    ("时间 shijian time 闹钟", "⏰"), ("钱 qian money", "💰"), ("红包 hongbao", "🧧"),
    ("工作 gongzuo work", "💼"), ("家 jia home 房子", "🏠"), ("车 che car", "🚗"),
    ("飞机 feiji plane", "✈️"), ("火车 huoche train", "🚄"), ("自行车 zixingche bike", "🚲"),
    ("足球 zuqiu football", "⚽"), ("篮球 lanqiu basketball", "🏀"), ("游戏 youxi game", "🎮"),
    ("灯泡 dengpao idea", "💡"), ("钥匙 yaoshi key", "🔑"), ("锁 suo lock", "🔒"),
    ("提醒 tixing bell", "🔔"), ("正确 zhengque ok", "✅"), ("错误 cuowu no", "❌"),
    ("警告 jinggao warning", "⚠️"), ("疑问 yiwen question", "❓"), ("感叹 gantan", "‼️"),
    ("厉害 lihai 满分", "💯"), ("累 lei tired", "😩"), ("困 kun sleepy", "😴"),
];

fn query_matches(aliases: &str, q: &str) -> bool {
    let q = q.to_ascii_lowercase();
    if q.is_empty() {
        return true;
    }
    aliases.split_whitespace().any(|a| {
        let a = a.to_ascii_lowercase();
        a == q || a.contains(&q)
    })
}

/// 按关键词（中文/拼音/英文）搜索表情。
pub fn search_emoji(q: &str) -> Vec<&'static str> {
    if q.is_empty() {
        return EMOJIS.to_vec();
    }
    let mut out: Vec<&'static str> = Vec::new();
    for (aliases, em) in EMOJI_SEARCH {
        if query_matches(aliases, q) && !out.contains(em) {
            out.push(em);
        }
    }
    out
}

/// 按关键词（中文/拼音/英文）搜索符号。
pub fn search_symbols(q: &str) -> Vec<&'static str> {
    if q.is_empty() {
        return SYMBOLS.to_vec();
    }
    let mut out: Vec<&'static str> = Vec::new();
    for (aliases, sym) in SYMBOL_SEARCH {
        if query_matches(aliases, q) && !out.contains(sym) {
            out.push(sym);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::suggest;

    #[test]
    fn suggests_common_emoji() {
        assert_eq!(suggest("开心"), Some("😊"));
        assert_eq!(suggest("谢谢"), Some("🙏"));
        assert_eq!(suggest("今天很开心"), Some("😊"));
        assert_eq!(suggest("的"), None);
        assert!(!super::SYMBOLS.is_empty());
        assert!(!super::EMOJIS.is_empty());
        assert!(super::search_emoji("xiao").contains(&"😄"));
        assert!(super::search_emoji("开心").contains(&"😄"));
        assert!(super::search_symbols("dunhao").contains(&"、"));
        assert!(super::search_emoji("love").contains(&"😍"));
    }
}
