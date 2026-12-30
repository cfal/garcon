---
title: "Tiếp tục cuộc trò chuyện với tác nhân khác"
description: "Chuyển từ Claude Code sang Codex trong cùng cuộc trò chuyện, kiểm tra khi nào thay đổi có hiệu lực và cấu hình rút gọn cho các cuộc trò chuyện dài."
---

Hãy chuyển tác nhân khi bạn muốn một tác nhân tiếp nối từ nơi tác nhân kia dừng lại. Garcon giữ nguyên cuộc trò chuyện và bản ghi hội thoại của nó. Tác nhân tiếp theo bắt đầu một phiên nhà cung cấp mới với phần lịch sử mà Garcon mang sang. Hãy giữ cùng trình thực thi và thư mục dự án để làm việc trên cùng các tệp, kể cả các thay đổi chưa commit.

## Tìm nguyên nhân lỗi với Claude Code và sửa nó bằng Codex {#trace-a-failure-with-claude-code-and-fix-it-with-codex}

1. Chọn một dự án trên trình thực thi nơi [cả hai tác nhân đều khả dụng](/vi/agents/). Bắt đầu cuộc trò chuyện Claude Code và đưa cho nó lệnh chạy bài kiểm thử đang lỗi. Ví dụ: “Chạy `bun test tests/parser.test.ts`. Truy vết lỗi đến nguyên nhân gốc và giải thích cần thay đổi gì. Không đụng vào tệp nào.”
2. Khi lượt kết thúc, hãy mở bộ chọn mô hình trong ô soạn tin nhắn của cùng cuộc trò chuyện đó. Chọn **Codex** và một mô hình. Kiểm tra trình thực thi, thư mục dự án và chế độ quyền trước khi gửi việc.
3. Tìm dòng **Tiếp tục từ Claude với Codex** trong bản ghi hội thoại. Cuộc trò chuyện đang rảnh có thể chuyển ngay mà không cần gửi tin nhắn. Nếu bạn thấy **Khi bạn gửi tin nhắn tiếp theo, cuộc trò chuyện này sẽ chuyển sang Codex**, thì lần chuyển đang chờ. Gửi prompt tiếp theo để áp dụng nó hoặc chọn **Hủy chuyển tác nhân** để ở lại với Claude.
4. Nhắc Codex: “Kiểm chứng chẩn đoán ở trên. Viết một bài kiểm thử hồi quy thất bại khi chưa sửa lỗi, sửa nguyên nhân gốc và chạy lại các bài kiểm thử trình phân tích cú pháp. Báo cáo các lệnh đã chạy và kết quả.”
5. Mở [Bàn làm việc Git](/vi/git/#inspect-and-compare) để xem lại bài kiểm thử và phần triển khai cùng nhau. Chạy lại bài kiểm thử trong terminal của dự án.

Chọn chế độ quyền được hỗ trợ hoặc giữ mặc định của tác nhân mới. Garcon áp dụng nó cùng lần chuyển. Nếu cuộc trò chuyện đang bận, lần chuyển có hiệu lực cùng tin nhắn tiếp theo của bạn và để các tin nhắn đã xếp hàng trước đó nguyên vẹn.

## Chuyển trong cuộc trò chuyện dài {#switch-in-a-long-chat}

Garcon bỏ qua bước tóm tắt khi toàn bộ lịch sử nó có thể mang sang vừa trong **100.000 token ước tính**. Lịch sử dài hơn cần bước rút gọn thành công. Garcon giữ tối đa ba lượt gần đây bên cạnh bản tóm tắt. Khi một lượt duy nhất quá lớn, Garcon tóm tắt phần lịch sử khả dụng và giữ một đoạn trích ngắn hơn, ưu tiên yêu cầu mới nhất và kết quả gần đây của bạn. Bản ghi hội thoại đầy đủ vẫn nằm trong cuộc trò chuyện.

Trong **Cài đặt > Máy chủ > Tự động hóa**, hãy bật **Bật rút gọn khi chuyển tác nhân**. Chọn **Mô hình rút gọn** có thể xử lý nội dung dự án và chọn **Cửa sổ ngữ cảnh của mô hình rút gọn** mà mô hình hỗ trợ (200.000, 500.000 hoặc 1.000.000 token). Garcon dùng tối đa 75% cửa sổ đó cho đầu vào, để chỗ cho phản hồi và phần chi phí bổ sung của nhà cung cấp.

Nếu việc rút gọn thất bại, Garcon để phiên mới ở trạng thái chưa bắt đầu. Hãy kiểm tra xem mô hình rút gọn có khả dụng không. Nếu yêu cầu tóm tắt vượt quá cửa sổ ngữ cảnh của nó, hãy rút ngắn chỉ dẫn tiếp theo của bạn hoặc chọn cửa sổ lớn hơn mà mô hình hỗ trợ. Nếu bạn đã chọn tác nhân mới, lựa chọn đó vẫn được giữ nguyên.

## Chọn cách tiếp tục {#choose-how-to-continue}

| Mục tiêu | Thao tác | Kết quả |
| --- | --- | --- |
| Đổi tác nhân | Chọn tác nhân và mô hình khác trong ô soạn tin nhắn | Cùng cuộc trò chuyện, phiên tác nhân mới kèm lịch sử kế thừa |
| Giảm ngữ cảnh trong phiên hiện tại | Dùng [`/compact`](/vi/slash-commands/#compaction-and-handoff) | Rút gọn gốc của nhà cung cấp khi được hỗ trợ |
| Bắt đầu một nhánh tiếp nối riêng | Gửi [`/handoff <prompt>`](/vi/executors/handoffs/#continue-in-a-new-chat) | Cuộc trò chuyện mới với ngữ cảnh đã rút gọn |
| Chạy trên máy tính khác | [Chọn trình thực thi và xác nhận thư mục dự án](/vi/executors/handoffs/#move-a-chat-to-another-executor) | Cùng cuộc trò chuyện trên máy tính nơi bạn đã chuẩn bị sẵn bản checkout và thông tin xác thực |
| Xuất ngữ cảnh | Dùng [`garcon-cli handoff <chat-id> --output handoff.xml`](/vi/cli-reference/#handoff-artifacts) | Ghi một tệp XML có giới hạn và để cuộc trò chuyện nguyên vẹn. Bỏ qua `--output` để ghi XML ra stdout. |
