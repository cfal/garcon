---
title: "Các nơi thực hiện lệnh"
description: "Chọn đúng nơi thực hiện lệnh của Garcon: lệnh bắt đầu bằng dấu gạch chéo trong ô soạn, lệnh do tác nhân viết, kỹ năng dùng lại hoặc CLI bên ngoài."
---

Chọn theo người khởi xướng thao tác và nơi thao tác đó chạy.

<h2 id="slash">Lệnh bắt đầu bằng dấu gạch chéo trong ô soạn</h2>

Nhập `/` trong ô soạn của cuộc trò chuyện để xem lệnh tích hợp và lệnh tác nhân tìm thấy. Các lệnh tích hợp của Garcon gồm xóa lịch sử đang hiển thị, fork, bàn giao, định hướng hàng đợi, thẻ và prompt trì hoãn. Các mục khả dụng tùy thuộc vào chế độ cuộc trò chuyện và khả năng của tích hợp. Xem [tham chiếu lệnh bắt đầu bằng dấu gạch chéo](/vi/slash-commands/).

<h2 id="composer">Đầu vào ô soạn tin nhắn</h2>

Văn bản trò chuyện thông thường trở thành prompt hoặc được xếp vào hàng đợi khi tác nhân đang bận. Tệp đính kèm và nhắc tệp bổ sung ngữ cảnh. Đoạn mẫu văn bản chèn văn bản có thể chỉnh sửa; đoạn mẫu script được đính kèm.

Trong [cuộc trò chuyện Shell hoặc Notes](/vi/shell/#literal-input) đã lưu, ô soạn tin nhắn xử lý `/rename`, `/move`, `/tag`, `/in`, `/fork` không kèm nội dung và `/clear` đã xác nhận. Khoảng trắng ở đầu bỏ qua các thao tác này. Shell vẫn có thể thực thi đầu vào đó. **`/in` có thể đặt lịch một lệnh chạy không người giám sát.** Hãy kiểm tra [Prompt theo lịch](/vi/schedules/#delayed-shell-commands-and-notes) để biết các công việc đang chờ.

<h2 id="skills">Kỹ năng và chỉ dẫn dùng lại</h2>

[Garcon Skills](/vi/skills/) dạy tác nhân cách dùng các giao diện phối hợp hiển thị. [Đoạn mẫu](/vi/snippets/) thêm chỉ dẫn dùng lại vào ngữ cảnh cuộc trò chuyện. Cài một kỹ năng không bật lệnh máy chủ, không cấp quyền truy cập không gian làm việc và không tự khởi chạy một chuyên gia nào.

<h2 id="agent-commands">Lệnh do tác nhân viết</h2>

Trợ lý đang chạy có thể yêu cầu các thao tác [Garcon Script](/vi/garcon-script/) như gửi tin nhắn, bắt đầu cuộc trò chuyện con và cập nhật ticket. [Quy tắc Script](/vi/permissions/#script-rules) của trình thực thi áp dụng cho cả khối Script lẫn lệnh cũ. Xem [lệnh do tác nhân viết](/vi/agent-commands/) để có ví dụ.

Với một quy trình lặp lại có liên quan đến nhiều cuộc trò chuyện, bước Shell hoặc quyết định, hãy [mô phỏng quy trình](/vi/workflows/) trước khi bắt đầu lần chạy thật.

<h2 id="results">Kết quả và sự không chắc chắn</h2>

Việc yêu cầu tạo được chấp nhận không phải việc tác vụ đã hoàn tất. Hãy giữ lại danh tính cuộc trò chuyện, lượt hoặc yêu cầu trả về, kiểm tra cuộc trò chuyện con hiển thị và đợi bằng đúng giao thức. Mất kết quả không chứng minh thao tác đã thất bại. Đừng mù quáng bắt đầu cuộc trò chuyện con thứ hai sau khi hết thời gian chờ.

<h2 id="cli">CLI bên ngoài</h2>

Dùng [quy trình CLI](/vi/cli/) để viết script tương tác với bộ điều khiển đang chạy. `--runtime` chọn nguồn đã xác thực; `--executor` chọn nơi công việc mới chạy. Các lần bắt đầu từ CLI vẫn là cuộc trò chuyện hiển thị bình thường. [Tài liệu tham chiếu đầy đủ](/vi/cli-reference/) bao gồm lựa chọn chính xác, đọc, ghi và hành vi chờ.
