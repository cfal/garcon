---
title: "Tạo và chạy cuộc trò chuyện"
description: "Chọn máy tính, dự án, tác nhân và mô hình, đính kèm ngữ cảnh và xử lý phê duyệt khi chạy một cuộc trò chuyện Garcon."
---

Một cuộc trò chuyện giữ lại cùng nhau chỉ dẫn, cài đặt tác nhân, lệnh gọi công cụ, phê duyệt và kết quả của một mạch công việc. Trình thực thi và thư mục dự án của nó quyết định nơi các thao tác công cụ diễn ra.

## Soạn một tác vụ rõ ràng {#compose-a-useful-task}

Chọn tác nhân và mô hình chính xác từ danh mục của trình thực thi đã chọn. Chỉ cấu hình mức suy luận và chế độ quyền ở những nơi tích hợp hỗ trợ. Hãy nêu rõ kết quả mong muốn, các tệp liên quan, ràng buộc và cách kiểm tra thành công.

Dùng nhắc tệp bằng `@` để cung cấp ngữ cảnh dự án. Việc phân giải tệp dùng máy tính đã chọn, không phải hệ thống tệp của trình duyệt. Đính kèm hình ảnh khi đường truyền đã chọn hỗ trợ. Hãy xem lại ngữ cảnh sau khi mở rộng trước khi gửi thông tin bí mật hoặc tệp lớn cho nhà cung cấp.

Chỉ dẫn mở đầu cung cấp chỉ dẫn dùng lại được; đoạn mẫu chèn văn bản có thể chỉnh sửa. Không nên dùng cái nào để che giấu tác vụ thực sự. Xem [chỉ dẫn mở đầu](/vi/preambles/) và [đoạn mẫu](/vi/snippets/).

## Theo dõi một lượt {#follow-a-turn}

Bản ghi hội thoại giữ lại tin nhắn người dùng, đầu ra trợ lý và hoạt động công cụ có kiểu. Mở rộng một lệnh gọi công cụ để xem tham số và kết quả của nó. Tùy chọn hiện quá trình suy luận và gộp công cụ chỉ là tùy chọn hiển thị, không thay đổi những gì tác nhân đã thực thi.

Thỉnh thoảng Claude trả lời bằng một bản cập nhật tiến độ: một ghi chú ngắn, cô đọng mà nó viết cho bạn trước một lệnh gọi công cụ. Garcon hiển thị những ghi chú đó như câu trả lời trợ lý thông thường, bất kể có hiện quá trình suy luận hay không. Chúng xuất hiện trong bản xem trước ở thanh bên, trong tìm kiếm, trong bản chia sẻ và xuất ra, và trong `garcon-cli read`. Vì nhà cung cấp trả chúng về ở dạng cô đọng, Garcon không bao giờ xem một ghi chú như vậy là lệnh, là câu trả lời cuối cùng của lượt hay là kết quả của cuộc trò chuyện con.

Dùng biểu tượng khiên nhà cung cấp cho quyền công cụ của tác nhân. [Quy tắc Script](/vi/permissions/#script-rules) của trình thực thi quyết định yêu cầu nào của trợ lý được chạy, hỏi trước hay bị từ chối. Để thu hẹp chúng cho một cuộc trò chuyện, mở **Quyền của Script** trong các điều khiển ô soạn tin nhắn hoặc trong **Cuộc trò chuyện mới**. Lựa chọn chỉ bớt quyền và đi cùng cuộc trò chuyện. Xem [Quyền Script trong một cuộc trò chuyện](/vi/permissions/#script-permissions-in-a-chat). Trả lời yêu cầu cấp quyền, câu hỏi có cấu trúc và phê duyệt Script ngay trong dòng. Hãy kiểm tra lệnh, thư mục và phạm vi được đề xuất trước khi phê duyệt. Lựa chọn thoát lập kế hoạch tùy thuộc vào tác nhân. Yêu cầu đã cũ hoặc ngoại tuyến có thể cần kết nối được làm mới trước khi Garcon nhận được quyết định.

## Gửi khi công việc đang chạy {#send-while-work-is-running}

Dùng hàng đợi cho các lượt tiếp theo. Chỉ dùng định hướng khi tích hợp hỗ trợ chèn chỉ dẫn vào lượt hiện tại. Dừng hoặc ngắt một cách có chủ đích khi công việc hiện tại không nên tiếp tục. Các điều khiển này có tác dụng khác nhau; xem [hàng đợi và định hướng](/vi/queues-and-steering/).

Khi bạn [chuyển tác nhân trong cùng cuộc trò chuyện](/vi/switching-agents/), tác nhân mới bắt đầu một phiên mới với lịch sử kế thừa. Nếu ô soạn tin nhắn hiện một lần chuyển đang chờ, tin nhắn tiếp theo của bạn sẽ áp dụng lần chuyển đó. Chọn **Hủy chuyển tác nhân** để giữ tác nhân hiện tại.

## Kết thúc và giữ lại công việc {#end-and-retain-work}

Đọc câu trả lời cuối cùng, kiểm tra diff thực tế và chạy các bước kiểm tra liên quan. Tin nhắn thông báo hoàn tất của tác nhân không phải bằng chứng là mã của nó đã qua bài kiểm thử của dự án bạn. Đổi tên/gắn thẻ cho kết quả, rồi lưu trữ cuộc trò chuyện để tìm kiếm sau.

Fork để khám phá cách tiếp cận khác, hoặc bàn giao sang một cuộc trò chuyện tiếp nối với ngữ cảnh có giới hạn. Chỉ xuất ra hoặc chia sẻ những nội dung bạn muốn công khai. Xem [lịch sử và chia sẻ](/vi/history-and-sharing/).

## Xóa và tải lại {#clear-and-reload}

`/clear` và **Xóa các tin nhắn trước đó** chỉ khả dụng trong các cuộc trò chuyện Shell và Notes. Sau khi bạn xác nhận, chúng xóa phần lịch sử đang hiển thị trong sổ bản ghi; chúng không hoàn tác các lệnh đã chạy.

Các cuộc trò chuyện với tác nhân AI không có những thao tác này. Dùng Tải lại để đọc lịch sử gốc hiện có, hoặc fork hay bàn giao sang một cuộc trò chuyện tiếp nối khi được hỗ trợ. Tải lại không phải là Hoàn tác chính xác cho các dòng chỉ có trong Garcon hoặc dòng kế thừa, và ẩn lịch sử không phải cách để làm mô hình quên.

Sau một kết quả không chắc chắn, hãy kiểm tra trạng thái và lịch sử trước khi gửi lại một thay đổi. Gửi lại cùng một đoạn văn bản có thể chạy thao tác đó hai lần.
